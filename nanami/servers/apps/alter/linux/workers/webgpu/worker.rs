//! A single native application owns this Linux ABI process. It selects
//! the Vulkan adapter via the staged ICD and supplies all shader code.
use nanami_uapi::alter::{venus, webgpu as wire};
use nanami_wgpu::{adapters, Draw, Target};
use std::{
    fs::{File, OpenOptions},
    io::{self, Error, ErrorKind},
    os::fd::{AsRawFd, FromRawFd},
    sync::atomic::{fence, AtomicU8, Ordering},
};

fn invalid() -> Error {
    ErrorKind::InvalidData.into()
}

/// Retain the writable mapping and its sealed descriptor through the
/// final completion. The launcher can map aliases to individual pages.
struct Shared {
    file: File,
    base: *mut u8,
    size: usize,
}

impl Shared {
    fn new(size: usize) -> io::Result<Self> {
        let fd = unsafe {
            libc::memfd_create(
                c"wgpu".as_ptr(),
                libc::MFD_ALLOW_SEALING | libc::MFD_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(size as u64)?;
        if unsafe {
            libc::fcntl(
                fd,
                libc::F_ADD_SEALS,
                libc::F_SEAL_SHRINK | libc::F_SEAL_GROW,
            )
        } < 0
        {
            return Err(Error::last_os_error());
        }
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(Self {
            file,
            base: base.cast(),
            size,
        })
    }

    fn copy(&mut self, offset: usize, bytes: &[u8]) {
        assert!(bytes.len() <= self.size - offset);
        // The native client reads only after the matching completion.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.base.add(offset), bytes.len());
        }
    }

    fn snapshot(&self, bytes: usize) -> io::Result<Vec<u8>> {
        if !(4..=venus::PAGE).contains(&bytes) {
            return Err(invalid());
        }
        fence(Ordering::Acquire);
        Ok((0..bytes)
            .map(|i| unsafe { AtomicU8::from_ptr(self.base.add(i)).load(Ordering::Relaxed) })
            .collect())
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.base.cast(), self.size);
        }
    }
}

fn control<T>(card: &File, op: u32, payload: &mut T) -> io::Result<()> {
    loop {
        let rc = unsafe { libc::ioctl(card.as_raw_fd(), op as _, payload as *mut T) };
        if rc >= 0 {
            return Ok(());
        }
        let error = Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn receive(card: &File) -> io::Result<[u64; 6]> {
    let mut wait = libc::pollfd {
        fd: card.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        match unsafe { libc::poll(&mut wait, 1, 30_000) } {
            1 if wait.revents & libc::POLLIN != 0 => break,
            0 => return Err(ErrorKind::TimedOut.into()),
            -1 if Error::last_os_error().kind() == ErrorKind::Interrupted => continue,
            _ => return Err(ErrorKind::BrokenPipe.into()),
        }
    }
    let mut header = [0u64; 6];
    control(card, wire::RECEIVE, &mut header)?;
    Ok(header)
}

struct Session {
    adapter: wgpu::Adapter,
    pages: Shared,
    target: Option<Target>,
    output: Option<Shared>,
    bytes: usize,
    has_compute: bool,
    #[cfg(feature = "profile")]
    completions: std::time::Duration,
}

fn word(bytes: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
}

fn adapter_reply(info: wgpu::AdapterInfo) -> [u8; 12 + 2 * wire::INFO_TEXT_BYTES] {
    let kind = match info.device_type {
        wgpu::DeviceType::Cpu => wire::SOFTWARE,
        wgpu::DeviceType::IntegratedGpu => wire::INTEGRATED,
        wgpu::DeviceType::DiscreteGpu => wire::DISCRETE,
        _ => wire::OTHER,
    };
    let mut reply = [0; 12 + 2 * wire::INFO_TEXT_BYTES];
    for (i, value) in [kind, info.vendor, info.device].into_iter().enumerate() {
        reply[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (field, text) in reply[12..]
        .chunks_mut(wire::INFO_TEXT_BYTES)
        .zip([info.driver, info.name])
    {
        let n = text.len().min(field.len() - 1);
        field[..n].copy_from_slice(&text.as_bytes()[..n]);
    }
    reply
}

impl Session {
    fn dispatch(&mut self, bytes: usize) -> io::Result<()> {
        let request = self.pages.snapshot(bytes)?;
        let get = |i| word(&request, i);
        match get(0) {
            wire::INFO if bytes == 4 => {
                self.pages
                    .copy(venus::PAGE, &adapter_reply(self.adapter.get_info()));
            }
            #[cfg(feature = "profile")]
            wire::PROFILE if bytes == 4 => {
                let data = self.target.as_ref().ok_or_else(invalid)?.profile(self.completions);
                for (i, value) in data.iter().enumerate() {
                    self.pages.copy(venus::PAGE + i * 8, &value.to_le_bytes());
                }
            }
            wire::CREATE if bytes > 16 && self.target.is_none() => {
                let (width, height, flags) = (get(1), get(2), get(3));
                if flags > 1 {
                    return Err(invalid());
                }
                let (_, bytes) = wire::layout(width, height).ok_or_else(invalid)?;
                let source = std::str::from_utf8(&request[16..]).map_err(|_| invalid())?;
                self.has_compute = flags == 1;
                self.target = Some(Target::new(
                    &self.adapter,
                    width,
                    height,
                    source,
                    self.has_compute,
                ));
                self.bytes = bytes;
            }
            wire::DRAW if bytes == wire::DRAW_BYTES => {
                let component = |i| f32::from_bits(get(i)) as f64;
                let clear = wgpu::Color {
                    r: component(3),
                    g: component(4),
                    b: component(5),
                    a: component(6),
                };
                let groups = [get(7), get(8), get(9)];
                let workgroups = (groups != [0; 3]).then_some(groups);
                if workgroups.is_some() && (!self.has_compute || groups.contains(&0)) {
                    return Err(invalid());
                }
                let draw = Draw {
                    clear,
                    vertices: get(1),
                    instances: get(2),
                    workgroups,
                };
                let output = self.output.as_mut().ok_or_else(invalid)?;
                self.target
                    .as_mut()
                    .ok_or_else(invalid)?
                    .draw(draw, |bytes| output.copy(0, bytes));
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }

    fn export(&mut self, id: u64, size: usize) -> io::Result<i32> {
        if self.output.is_some()
            || self.bytes == 0
            || id != wire::OUTPUT
            || size != self.bytes.next_multiple_of(venus::PAGE)
        {
            return Err(invalid());
        }
        let output = Shared::new(size)?;
        let fd = output.file.as_raw_fd();
        self.output = Some(output);
        Ok(fd)
    }
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let service = match (args.next().as_deref(), args.next()) {
        (None, None) => false,
        (Some("--gpu-service"), None) => true,
        _ => return Err(invalid()),
    };
    let card = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/dri/card0")?;
    // Venus opens the render node during adapter discovery. Acquire the
    // dedicated provider before wgpu enumerates any devices.
    let pages = Shared::new(2 * venus::PAGE)?;
    let mut registration = [
        wire::WORKER_ABI,
        wire::VERSION,
        0,
        venus::PAGE as u32,
        pages.file.as_raw_fd() as u32,
    ];
    if service {
        control(&card, wire::REGISTER_GPU, &mut registration)?;
    }
    let adapter = adapters()
        .into_iter()
        .find(|a| !service || nanami_wgpu::hardware_venus(&a.get_info()))
        .ok_or_else(invalid)?;
    let mut session = Session {
        pages,
        adapter,
        target: None,
        output: None,
        bytes: 0,
        has_compute: false,
        #[cfg(feature = "profile")]
        completions: Default::default(),
    };
    if !service {
        control(&card, wire::REGISTER, &mut registration)?;
    }
    loop {
        let [token, id, bytes, op, _, _] = receive(&card)?;
        if op >> 32 != u64::from(venus::CONTEXT) {
            return Err(invalid());
        }
        let result = match op as u32 {
            wire::WORKER_CLOSE => return Ok(()),
            wire::WORKER_EXPORT => session.export(id, bytes as usize),
            wire::WORKER_DISPATCH => session.dispatch(bytes as usize).map(|_| 0),
            _ => Err(invalid()),
        };
        let status =
            u64::from(result.is_err()) | ((result.as_ref().copied().unwrap_or(0) as u64) << 32);
        fence(Ordering::Release);
        #[cfg(feature = "profile")]
        let start = (op as u32 == wire::WORKER_DISPATCH && session.output.is_some())
            .then(std::time::Instant::now);
        control(&card, wire::COMPLETE, &mut [token, status])?;
        #[cfg(feature = "profile")]
        if let Some(start) = start {
            session.completions += start.elapsed();
        }
        result?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_command_bounds_and_seals() {
        let mut pages = Shared::new(2 * venus::PAGE).unwrap();
        assert!(pages.file.set_len(0).is_err());
        assert!(pages.file.set_len(3 * venus::PAGE as u64).is_err());
        for n in [0, 3, venus::PAGE + 1, usize::MAX] {
            assert!(pages.snapshot(n).is_err());
        }
        pages.copy(0, &[1, 2, 3, 4, 5]);
        let copy = pages.snapshot(5).unwrap();
        pages.copy(0, &[0; 5]);
        assert_eq!(copy, [1, 2, 3, 4, 5]);
    }

    #[test]
    #[ignore = "requires Vulkan Lavapipe"]
    fn render_only_without_compute_preserves_odd_width_rows() {
        let adapter = adapters()
            .into_iter()
            .find(|a| {
                let info = a.get_info();
                info.device_type == wgpu::DeviceType::Cpu && info.driver == "llvmpipe"
            })
            .unwrap();
        let mut session = Session {
            pages: Shared::new(2 * venus::PAGE).unwrap(),
            adapter,
            target: None,
            output: None,
            bytes: 0,
            has_compute: false,
            #[cfg(feature = "profile")]
            completions: Default::default(),
        };
        let write = |session: &mut Session, args: &[u32], text: &str| {
            let mut data: Vec<u8> = args.iter().flat_map(|n| n.to_le_bytes()).collect();
            data.extend_from_slice(text.as_bytes());
            session.pages.copy(0, &data);
            session.dispatch(data.len())
        };
        assert!(session.export(1, 4096).is_err());
        assert!(write(&mut session, &[wire::CREATE, 0, 1, 0], "x").is_err());
        let source = r#"
            @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
                let x = select(-1.0, 3.0, i == 2u);
                let y = select(-1.0, 3.0, i == 1u);
                return vec4f(x, y, 0, 1);
            }
            @fragment fn fs() -> @location(0) vec4f { return vec4f(0,0,1,1); }
        "#;
        write(&mut session, &[wire::CREATE, 65, 19, 0], source).unwrap();
        assert!(write(&mut session, &[wire::CREATE, 8, 8, 0], source).is_err());
        assert!(session.export(wire::OUTPUT, 4096).is_err());
        session.export(wire::OUTPUT, 12288).unwrap();
        assert!(session.export(wire::OUTPUT, 12288).is_err());
        let mut draw = [wire::DRAW, 3, 1, 0, 0, 0, 0, 1, 1, 1];
        assert!(write(&mut session, &draw, "").is_err());
        draw[7..].fill(0);
        write(&mut session, &draw, "").unwrap();
        assert!(write(&mut session, &[wire::PROFILE, 0], "").is_err());
        #[cfg(feature = "profile")]
        {
            write(&mut session, &[wire::PROFILE], "").unwrap();
            let count = unsafe { session.pages.base.add(venus::PAGE).cast::<u64>().read() };
            assert_eq!(u64::from_le(count), 1);
        }
        #[cfg(not(feature = "profile"))]
        assert!(write(&mut session, &[wire::PROFILE], "").is_err());
        let output = session.output.as_ref().unwrap();
        for y in 0..19 {
            for x in 0..65 {
                let address = unsafe { output.base.add(y * 512 + x * 4).cast::<u32>() };
                assert_eq!(unsafe { address.read() }, 0xff0000ff);
            }
        }
    }
}
