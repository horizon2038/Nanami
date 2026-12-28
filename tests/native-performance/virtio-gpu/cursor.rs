use super::*;
use nanami_uapi::gfx::display::transaction as tx;

struct TwoQueues {
    cursor: bool,
    regs: [u32; 56],
    received: u16,
    used: u16,
    defer: bool,
    pending: Vec<u16>,
    commands: Vec<(u32, u32, u32, u32)>,
    hotspot: [u32; 2],
}

impl TwoQueues {
    fn address(&self, reg: usize) -> usize {
        let physical = self.regs[reg] as usize | ((self.regs[reg + 4] as usize) << 32);
        model(|m| m.local(physical, 32))
    }

    fn complete(&mut self, head: u16) {
        let used = self.address(48);
        let at = used + 4 + self.used as usize % self.regs[24] as usize * 8;
        unsafe {
            store32(at, head.into());
            store32(at + 4, 0);
            self.used = self.used.wrapping_add(1);
            store16(used + 2, self.used);
        }
    }
}

impl Transport for TwoQueues {
    fn read(&self, reg: Word, width: Word) -> u32 {
        if self.cursor && reg >= 24 {
            self.regs[reg]
        } else {
            Hardware.read(reg, width)
        }
    }

    fn write(&mut self, reg: Word, width: Word, value: u32) {
        if reg == 22 {
            self.cursor = value == 1;
        } else if self.cursor && reg >= 24 {
            self.regs[reg] = value;
        } else {
            Hardware.write(reg, width, value);
        }
    }

    fn notify_offset(&self, offset: u32) -> Result<Word, RequestError> {
        Ok(offset as Word * 8)
    }

    fn notify(&mut self, offset: Word, queue: u16) -> Result<(), RequestError> {
        if queue == 0 {
            return Hardware.notify(offset, queue);
        }
        assert_eq!(
            (queue, offset, self.regs[26], self.regs[28]),
            (1, 40, 0xffff, 1)
        );
        let available = self.address(40);
        let index = self.received as usize % self.regs[24] as usize;
        let head = unsafe { load16(available + 4 + index * 2) };
        assert!(!self.pending.contains(&head));
        self.received = self.received.wrapping_add(1);
        assert_eq!(unsafe { load16(available + 2) }, self.received);
        let d = self.address(32) + head as usize * 16;
        let physical = unsafe { (d as *const u64).read() } as usize;
        assert_eq!(unsafe { load32(d + 8) }, 56);
        assert_eq!(unsafe { load16(d + 12) }, 1);
        assert_eq!(unsafe { load16(d + 14) }, head + 1);
        assert_eq!(unsafe { load16(d + 28) }, 2);
        let command = model(|m| m.local(physical, 56));
        let word = |offset| unsafe { load32(command + offset) };
        assert_eq!(word(24), 2);
        assert_eq!((word(4), word(36), word(52)), (0, 0, 0));
        let hot = [word(44), word(48)];
        if word(0) == wire::UPDATE_CURSOR && word(40) != 0 {
            self.hotspot = hot;
            model(|m| {
                let sprite = &m.resources[&word(40)];
                assert_eq!(sprite.format, 1);
                assert_eq!(sprite.pixels[..4], [1, 2, 3, 4]);
                assert_eq!(m.commands.last(), Some(&wire::TRANSFER));
            });
        } else {
            assert_eq!(hot, [0, 0]);
        }
        self.commands.push((word(0), word(40), word(28), word(32)));
        if self.defer {
            self.pending.push(head);
        } else {
            self.complete(head);
        }
        Ok(())
    }
}

fn device() -> driver::Display<TwoQueues> {
    reset();
    let mut regs = [0; 56];
    regs[24] = 16;
    regs[30] = 5;
    let mut q = queue::Queue::new(
        TwoQueues {
            cursor: false,
            regs,
            received: 0,
            used: 0,
            defer: false,
            pending: Vec::new(),
            commands: Vec::new(),
            hotspot: [0, 0],
        },
        24,
    );
    q.initialize().unwrap();
    let mut d = driver::Display::new(q, 2, Layout::new(80, 40, 0).unwrap());
    assert_ne!(d.display().unwrap().info.features & tx::HARDWARE_CURSOR, 0);
    d.legacy_buffer(42).unwrap();
    d
}

#[test]
fn fenced_argb_upload_and_async_moves_survive_wrap_without_control_traffic() {
    let mut display = device();
    let mut service = Service::default();
    let params = [64 | (64 << 32), 256, tx::ARGB8888 as Word, 0];
    let (id, address) = service
        .request(42, tx::CREATE_CURSOR, params, &mut display)
        .unwrap();
    unsafe {
        store32(address, 0x04030201);
    }
    service
        .request(42, tx::SET_CURSOR, [id, 0, 0, 0], &mut display)
        .unwrap();
    let count = model(|m| m.commands.len());
    assert_eq!(display.queue.transport.hotspot, [0, 0]);
    for i in 0..65_537 {
        let position = (i % 80) | ((i % 40) << 32);
        service
            .request(42, tx::MOVE_CURSOR, [id, position, 0, 0], &mut display)
            .unwrap();
    }
    assert_eq!(model(|m| m.commands.len()), count);
    service
        .request(42, DESTROY, [id, 0, 0, 0], &mut display)
        .unwrap();
    let commands = &display.queue.transport.commands;
    assert_eq!(commands[0], (wire::UPDATE_CURSOR, 2, 0, 0));
    assert_eq!(commands[42], (wire::MOVE_CURSOR, 2, 41, 1));
    assert_eq!(*commands.last().unwrap(), (wire::UPDATE_CURSOR, 0, 0, 0));
    assert!(!model(|m| m.resources.contains_key(&2)));
}

#[test]
fn virtio_cursor_upload_carries_the_hotspot_and_moves_keep_logical_coordinates() {
    let mut display = device();
    let mut service = Service::default();
    let mut call = |code, args| service.request(42, code, args, &mut display);
    let (id, address) = call(tx::CREATE_CURSOR, [64 | 64 << 32, 256, tx::ARGB8888 as Word, 0]).unwrap();
    unsafe { store32(address, 0x04030201) };
    call(tx::SET_CURSOR, [id, 15 | 27 << 32, 11 | 12 << 32, 0]).unwrap();
    call(tx::MOVE_CURSOR, [id, 0, 0, 0]).unwrap();
    call(DESTROY, [id, 0, 0, 0]).unwrap();
    let q = &display.queue.transport;
    assert_eq!(q.hotspot, [11, 12]);
    assert_eq!(q.commands, [
        (wire::UPDATE_CURSOR, 2, 15, 27),
        (wire::MOVE_CURSOR, 2, 0, 0),
        (wire::UPDATE_CURSOR, 0, 0, 0),
    ]);
}

#[test]
fn cursor_replacement_retires_the_old_plane_and_transfers_into_the_same_resource() {
    let mut display = device();
    assert_ne!(display.display().unwrap().info.features & tx::CURSOR_REUSE, 0);
    let mut service = Service::default();
    let mut call = |code, args| service.request(42, code, args, &mut display);
    let (id, address) = call(tx::CREATE_CURSOR, [64 | 64 << 32, 256, tx::ARGB8888 as Word, 0]).unwrap();
    unsafe { store32(address, 0x04030201) };
    call(tx::SET_CURSOR, [id, 0, 0, 0]).unwrap();
    let next = [id, 5 | 8 << 32, 3 | 4 << 32, 0];
    call(tx::PREPARE_CURSOR_UPDATE, next).unwrap();
    assert!(call(tx::MOVE_CURSOR, [id, 0, 0, 0]).is_err());
    unsafe { store32(address + 4, 0x08070605) };
    call(tx::SET_CURSOR, next).unwrap();
    model(|m| assert_eq!(m.resources[&2].pixels[4..8], [5, 6, 7, 8]));
    call(DESTROY, [id, 0, 0, 0]).unwrap();
    let q = &display.queue.transport;
    assert_eq!(q.hotspot, [3, 4]);
    assert_eq!(q.commands, [
        (wire::UPDATE_CURSOR, 2, 0, 0),
        (wire::UPDATE_CURSOR, 0, 0, 0),
        (wire::UPDATE_CURSOR, 2, 5, 8),
        (wire::UPDATE_CURSOR, 0, 0, 0),
    ]);
}

#[test]
fn cursor_reclaims_by_id_and_quarantines_bad_completions_independently() {
    let mut d = device();
    let q = &mut d.queue;
    q.transport.defer = true;
    for i in 0..4 {
        q.cursor(2, 1, i, 0, None).unwrap();
    }
    let head = q.transport.pending.remove(2);
    q.transport.complete(head);
    q.cursor(2, 1, 10, 0, None).unwrap();
    assert_eq!(q.transport.pending.last(), Some(&head));
    q.transport.complete(9);
    assert!(q.cursor(2, 1, 20, 0, None).is_err());
    assert!(!q.cursor_available());
    assert!(q.ensure_healthy().is_ok());
    let full = full(d.layout);
    d.legacy_present(42, full.position(), full.size()).unwrap();
}
