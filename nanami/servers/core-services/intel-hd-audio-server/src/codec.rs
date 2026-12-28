//! Find an analog path by walking the codec's connection lists backwards
//! from an output pin. Widget IDs and the locations of amps vary by codec.
use nanami_client::RequestError;

const GET_PARAMETER: u32 = 0xf0000;
const GET_CONNECTION: u32 = 0xf0200;
const GET_CONFIG: u32 = 0xf1c00;
const WIDGET: u32 = 9;
const PIN_CAPS: u32 = 12;
const DIGITAL: u32 = 1 << 9;
const POWER: u32 = 1 << 10;
const OUT_AMP: u32 = 1 << 2;
const IN_AMP: u32 = 1 << 1;
const MAX_NODES: usize = 128;
pub const FORMAT: u16 = 0x11; // PCM, 48 kHz, 16 bits, 2 channels
pub const TAG: u8 = 1;

pub trait Link {
    fn command(&mut self, address: u8, node: u8, verb: u32) -> Result<u32, RequestError>;
    fn settle(&mut self) -> Result<(), RequestError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub address: u8,
    pub vendor: u32,
    pub pin: u8,
    pub dac: u8,
}

struct Codec<'a, L> {
    bus: &'a mut L,
    address: u8,
}

fn node_range(response: u32) -> Option<core::ops::Range<u8>> {
    let start = (response >> 16) as u8;
    let end = start.checked_add(response as u8)?;
    (start != 0 && end > start && end as usize <= MAX_NODES).then_some(start..end)
}

#[derive(Default, Clone, Copy)]
struct Edge {
    sink: u8,
    input: u8,
}

impl<L: Link> Codec<'_, L> {
    fn verb(&mut self, node: u8, verb: u32) -> Result<u32, RequestError> {
        self.bus.command(self.address, node, verb)
    }

    fn param(&mut self, node: u8, id: u32) -> Result<u32, RequestError> {
        self.verb(node, GET_PARAMETER | id)
    }

    fn power_up(&mut self, node: u8) -> Result<(), RequestError> {
        self.verb(node, 0x70500)?;
        self.bus.settle()
    }

    // Expand short/long connection lists and ranges. The selector takes
    // the expanded input number, not the offset in the encoded list.
    fn inputs(&mut self, node: u8, mut visit: impl FnMut(u8, u8)) -> Result<(), RequestError> {
        let spec = self.param(node, 0x0e)?;
        let bits = if spec & 0x80 != 0 { 16 } else { 8 };
        let flag = 1u32 << (bits - 1);
        let count = spec & 0x7f;
        let mut data = 0;
        let mut previous = 0;
        let mut index = 0u16;
        for offset in 0..count {
            if offset % (32 / bits) == 0 {
                data = self.verb(node, GET_CONNECTION | offset)?;
            }
            let last = data & (flag - 1);
            let first = if data & flag != 0 {
                if previous == 0 || last <= previous {
                    return Err(RequestError::Protocol);
                }
                previous + 1
            } else {
                last
            };
            if first == 0 || last >= MAX_NODES as u32 || index as u32 + last - first >= 256 {
                return Err(RequestError::Protocol);
            }
            for source in first..=last {
                visit(source as u8, index as u8);
                index += 1;
            }
            data >>= bits;
            previous = last;
        }
        Ok(())
    }

    fn unmute(
        &mut self,
        group: u8,
        node: u8,
        caps: u32,
        input: Option<u8>,
    ) -> Result<(), RequestError> {
        let source = if caps & (1 << 3) != 0 { node } else { group };
        let (param, direction) = if let Some(i) = input {
            if caps & IN_AMP == 0 {
                return Ok(());
            }
            if i > 15 {
                return Err(RequestError::Unsupported);
            }
            (0x0d, 0x4000 | u32::from(i) << 8)
        } else {
            if caps & OUT_AMP == 0 {
                return Ok(());
            }
            (0x12, 0x8000)
        };
        let amp = self.param(source, param)?;
        // Offset is the 0 dB step. Never add gain to the signal.
        let gain = (amp & 127).min((amp >> 8) & 127);
        self.verb(node, 0x30000 | direction | 0x3000 | gain)?;
        Ok(())
    }

    fn connect(
        &mut self,
        group: u8,
        pin: u8,
        dac: u8,
        via: &[Edge; MAX_NODES],
    ) -> Result<(), RequestError> {
        let mut node = dac;
        while node != pin {
            let next = via[node as usize];
            let caps = self.param(next.sink, WIDGET)?;
            if caps & POWER != 0 {
                self.power_up(next.sink)?;
            }
            let mixer = caps >> 20 & 15 == 2;
            if !mixer && self.param(next.sink, 0x0e)? & 127 > 1 {
                self.verb(next.sink, 0x70100 | u32::from(next.input))?;
            }
            self.unmute(
                group,
                next.sink,
                caps,
                Some(if mixer { next.input } else { 0 }),
            )?;
            self.unmute(group, next.sink, caps, None)?;
            node = next.sink;
        }
        let caps = self.param(pin, PIN_CAPS)?;
        if caps & (1 << 16) != 0 {
            let previous = self.verb(pin, 0xf0c00)?;
            self.verb(pin, 0x70c02 | (previous & 5))?;
        }
        self.verb(pin, if caps & 8 != 0 { 0x707c0 } else { 0x70740 })?;
        let caps = self.param(dac, WIDGET)?;
        if caps & POWER != 0 {
            self.power_up(dac)?;
        }
        self.verb(dac, 0x20000 | u32::from(FORMAT))?;
        self.verb(dac, 0x70600 | (u32::from(TAG) << 4))?;
        self.unmute(group, dac, caps, None)
    }

    fn route(
        &mut self,
        group: u8,
        pin: u8,
        nodes: core::ops::Range<u8>,
    ) -> Result<Option<u8>, RequestError> {
        // Visit a widget once, even for cyclic mixers. Only configure
        // hardware after locating a converter with the required format.
        let mut via = [Edge::default(); MAX_NODES];
        let mut queue = [0u8; MAX_NODES];
        queue[0] = pin;
        via[pin as usize].sink = pin;
        let (mut head, mut tail) = (0, 1);
        while head < tail {
            let node = queue[head];
            head += 1;
            let caps = self.param(node, WIDGET)?;
            if caps & DIGITAL != 0 {
                continue;
            }
            match caps >> 20 & 15 {
                0 if caps & 1 != 0 => {
                    let source = if caps & (1 << 4) != 0 { node } else { group };
                    let needed = (1 << 6) | (1 << 17);
                    if self.param(source, 0x0a)? & needed != needed
                        || self.param(source, 0x0b)? & 1 == 0
                    {
                        continue;
                    }
                    self.connect(group, pin, node, &via)?;
                    return Ok(Some(node));
                }
                2 | 3 | 4 if node == pin || caps >> 20 & 15 != 4 => {
                    if caps & (1 << 8) == 0 {
                        continue;
                    }
                    self.inputs(node, |src, input| {
                        if nodes.contains(&src) && via[src as usize].sink == 0 {
                            via[src as usize] = Edge { sink: node, input };
                            queue[tail] = src;
                            tail += 1;
                        }
                    })?;
                }
                _ => {}
            }
        }
        Ok(None)
    }

    fn find(&mut self) -> Result<Option<Output>, RequestError> {
        let vendor = self.param(0, 0)?;
        if vendor == 0 || vendor == u32::MAX {
            return Ok(None);
        }
        let Some(groups) = node_range(self.param(0, 4)?) else {
            return Ok(None);
        };
        for group in groups {
            if self.param(group, 5)? & 0xff != 1 {
                continue;
            }
            let Some(nodes) = node_range(self.param(group, 4)?) else {
                continue;
            };
            if self.param(group, 0x0f)? & 1 != 0 {
                self.power_up(group)?;
            }
            for pin in nodes.clone() {
                let caps = self.param(pin, WIDGET)?;
                if caps >> 20 & 15 != 4
                    || caps & DIGITAL != 0
                    || self.param(pin, PIN_CAPS)? & 0x10 == 0
                {
                    continue;
                }
                // Leave unconnected, input-only and digital pins alone.
                let config = self.verb(pin, GET_CONFIG)?;
                if config >> 30 == 1 || config >> 20 & 15 > 2 {
                    continue;
                }
                if let Some(dac) = self.route(group, pin, nodes.clone())? {
                    return Ok(Some(Output {
                        address: self.address,
                        vendor,
                        pin,
                        dac,
                    }));
                }
            }
        }
        Ok(None)
    }
}

pub fn configure(bus: &mut impl Link, present: u16) -> Result<Output, RequestError> {
    for address in 0..15 {
        if present & (1 << address) != 0 {
            let mut codec = Codec { bus, address };
            if let Some(output) = codec.find()? {
                return Ok(output);
            }
        }
    }
    Err(RequestError::Unsupported)
}
