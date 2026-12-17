//! Immutable classic BPF filters for the Linux syscall entry point.
//! Instructions are copied once at installation. No branch can jump
//! backwards, and reads can only address the 64-byte seccomp_data record.
use alloc::{collections::BTreeMap, rc::Rc, vec, vec::Vec};

pub const MAX_INSNS: usize = 4096;
const MAX_PATH: usize = 32768;
pub const KILL_PROCESS: u32 = 0x8000_0000;
pub const TRAP: u32 = 0x0003_0000;
pub const ERRNO: u32 = 0x0005_0000;
pub const ALLOW: u32 = 0x7fff_0000;
const ACTION: u32 = 0xffff_0000;

pub fn supported(action: u32) -> bool {
    matches!(action, KILL_PROCESS | TRAP | ERRNO | ALLOW)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Unsupported,
    TooLong,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Instruction {
    pub code: u16,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}

const _: () = assert!(core::mem::size_of::<Instruction>() == 8);

#[derive(Default)]
pub struct Filters {
    // Empty for the usual desktop. Fork shares bytecode but not future installs.
    tasks: BTreeMap<usize, Vec<Rc<[Instruction]>>>,
}

impl Filters {
    pub const fn new() -> Self {
        Self {
            tasks: BTreeMap::new(),
        }
    }

    pub fn active(&self, pid: usize) -> bool {
        !self.tasks.is_empty() && self.tasks.contains_key(&pid)
    }

    pub fn count(&self, pid: usize) -> usize {
        self.tasks.get(&pid).map_or(0, Vec::len)
    }

    pub fn can_sync(&self, caller: usize, peer: usize) -> bool {
        let Some(theirs) = self.tasks.get(&peer) else {
            return true;
        };
        self.tasks.get(&caller).is_some_and(|ours| {
            theirs.len() <= ours.len() && theirs.iter().zip(ours).all(|(a, b)| Rc::ptr_eq(a, b))
        })
    }

    pub fn inherit(&mut self, parent: usize, child: usize) {
        if let Some(filters) = self.tasks.get(&parent) {
            self.tasks.insert(child, filters.clone());
        }
    }

    pub fn remove(&mut self, pid: usize) {
        self.tasks.remove(&pid);
    }

    pub fn install(&mut self, pid: usize, code: Vec<Instruction>) -> Result<(), Error> {
        verify(&code)?;
        let previous: usize = self
            .tasks
            .get(&pid)
            .into_iter()
            .flatten()
            .map(|p| p.len() + 4)
            .sum();
        if code.len() + previous > MAX_PATH {
            return Err(Error::TooLong);
        }
        self.tasks.entry(pid).or_default().push(code.into());
        Ok(())
    }

    #[inline]
    pub fn evaluate(&self, pid: usize, nr: usize, ip: usize, args: &[usize; 6]) -> u32 {
        if self.tasks.is_empty() {
            return ALLOW;
        }
        let Some(filters) = self.tasks.get(&pid) else {
            return ALLOW;
        };
        let mut result = ALLOW;
        for filter in filters.iter().rev() {
            let value = execute(filter, nr, ip, args);
            // Lower signed action wins. On a tie keep the most recent data.
            if ((value & ACTION) as i32) < ((result & ACTION) as i32) {
                result = value;
            }
        }
        result
    }
}

pub const ARCH: u32 = if cfg!(target_arch = "x86_64") {
    0xc000_003e
} else {
    0xc000_00b7
};

fn word(offset: u32, nr: usize, ip: usize, args: &[usize; 6]) -> u32 {
    let value = match offset {
        0 => return nr as u32,
        4 => return ARCH,
        8 | 12 => ip,
        _ => args[(offset as usize - 16) / 8],
    };
    (value >> ((offset & 4) * 8)) as u32
}

fn verify(program: &[Instruction]) -> Result<(), Error> {
    if program.is_empty() || program.len() > MAX_INSNS || program.last().unwrap().code != 0x06 {
        return Err(Error::Invalid);
    }
    // The intersection of initialized scratch words at all incoming edges.
    let mut incoming = vec![None; program.len()];
    incoming[0] = Some(0u16);
    for (i, insn) in program.iter().enumerate() {
        let mut initialized = incoming[i];
        let k = insn.k;
        let jumps = match insn.code {
            0x06 => {
                if !supported(k & ACTION) {
                    return Err(Error::Unsupported);
                }
                continue;
            }
            0x20 if k < 64 && k % 4 == 0 => [0, 0], // LD W ABS
            0x00 | 0x01 | 0x80 | 0x81 | 0x07 | 0x87 => [0, 0],
            0x02 | 0x03 if k < 16 => {
                initialized = initialized.map(|mask| mask | (1 << k));
                [0, 0]
            }
            0x60 | 0x61 if k < 16 => {
                if initialized.is_some_and(|mask| mask & (1 << k) == 0) {
                    return Err(Error::Invalid);
                }
                [0, 0]
            }
            0x05 => [k, k], // JA
            0x15 | 0x1d | 0x25 | 0x2d | 0x35 | 0x3d | 0x45 | 0x4d => {
                [insn.jt.into(), insn.jf.into()]
            }
            0x34 | 0x94 if k == 0 => return Err(Error::Invalid),
            0x64 | 0x74 if k >= 32 => return Err(Error::Invalid),
            0x04 | 0x0c | 0x14 | 0x1c | 0x24 | 0x2c | 0x34 | 0x3c | 0x44 | 0x4c | 0x54 | 0x5c
            | 0x64 | 0x6c | 0x74 | 0x7c | 0x84 | 0x94 | 0x9c | 0xa4 | 0xac => [0, 0],
            _ => return Err(Error::Invalid),
        };
        for jump in jumps {
            let next = incoming
                .get_mut(i + 1 + jump as usize)
                .ok_or(Error::Invalid)?;
            if let Some(mask) = initialized {
                *next = Some(next.unwrap_or(mask) & mask);
            }
        }
    }
    Ok(())
}

fn execute(program: &[Instruction], nr: usize, ip: usize, args: &[usize; 6]) -> u32 {
    let (mut acc, mut x, mut pc) = (0u32, 0u32, 0usize);
    let mut scratch = [0; 16];
    while let Some(insn) = program.get(pc) {
        pc += 1;
        let k = insn.k;
        let operand = if insn.code & 8 == 0 { k } else { x };
        match insn.code {
            0x06 => return k,
            0x20 => acc = word(k, nr, ip, args),
            0x00 => acc = k,
            0x01 => x = k,
            0x80 => acc = 64,
            0x81 => x = 64,
            0x07 => x = acc,
            0x87 => acc = x,
            0x02 => scratch[k as usize] = acc,
            0x03 => scratch[k as usize] = x,
            0x60 => acc = scratch[k as usize],
            0x61 => x = scratch[k as usize],
            0x05 => pc += k as usize,
            0x15 | 0x1d | 0x25 | 0x2d | 0x35 | 0x3d | 0x45 | 0x4d => {
                let condition = match insn.code >> 4 {
                    1 => acc == operand,
                    2 => acc > operand,
                    3 => acc >= operand,
                    _ => acc & operand != 0,
                };
                pc += if condition { insn.jt } else { insn.jf } as usize;
            }
            0x04 | 0x0c => acc = acc.wrapping_add(operand),
            0x14 | 0x1c => acc = acc.wrapping_sub(operand),
            0x24 | 0x2c => acc = acc.wrapping_mul(operand),
            0x34 | 0x3c | 0x94 | 0x9c if operand == 0 => return KILL_PROCESS,
            0x34 | 0x3c => acc /= operand,
            0x44 | 0x4c => acc |= operand,
            0x54 | 0x5c => acc &= operand,
            0x64 | 0x6c => acc = acc.wrapping_shl(operand),
            0x74 | 0x7c => acc = acc.wrapping_shr(operand),
            0x84 => acc = acc.wrapping_neg(),
            0x94 | 0x9c => acc %= operand,
            0xa4 | 0xac => acc ^= operand,
            _ => return KILL_PROCESS,
        }
    }
    KILL_PROCESS
}
