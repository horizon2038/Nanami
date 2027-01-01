//! Direct in-process Mesa ABI. The test engine only inspects mappings.
use super::*;
use crate::mesa::{
    abi::{Api, Packet, SyncOp},
    Resident,
};
use std::ptr;

fn resident<F: FnMut(Word, Word) -> Retirement>(pages: Word, inspect: F) -> Resident<Inspector<F>> {
    Resident::new(
        7,
        pages * PAGE,
        Inspector {
            tables: ppgtt::PageTables::new(8).unwrap(),
            inspect,
        },
    )
}

#[test]
fn render_budget_respects_free_ram_and_server_capacity_without_rounding_up() {
    use crate::mesa::render_budget;
    // Coffee Lake desktop at boot. The private ANV heap rounds 3/4
    // of the resident pool down to a page.
    let pool = render_budget(1_569_775_616, 7_761_780_736).unwrap();
    assert_eq!(pool, 1_167_122_432);
    assert_eq!((pool / 4 * 3) & !(PAGE - 1), 875_339_776);
    // The larger boot range still shares the frame directory with
    // the program, stack, display and already mapped driver objects.
    assert_eq!(render_budget(2048 << 20, 8 << 30), Ok(1664 << 20));
    let expanded = render_budget((2048 - 128) << 20, 7_761_780_736).unwrap();
    assert_eq!((expanded / 4 * 3) & !(PAGE - 1), 1152 << 20);
    assert_eq!(render_budget(2048 << 20, 4 << 30), Ok(1 << 30));
    assert_eq!(render_budget(1536 << 20, 8 << 30), Ok(1152 << 20));
    assert_eq!(render_budget(1 << 30, 4 << 30), Ok(640 << 20));
    assert_eq!(render_budget(768 << 20, 4 << 30), Ok(384 << 20));
    assert_eq!(render_budget(512 << 20, 4 << 30), Ok(256 << 20));
    assert_eq!(render_budget(1 << 30, 512 << 20), Ok(128 << 20));
    assert_eq!(render_budget(1 << 30, 256 << 20), Ok(64 << 20));
    assert_eq!(render_budget(8 * PAGE - 1, usize::MAX), Ok(2 * PAGE));
    assert_eq!(render_budget(usize::MAX, 8 * PAGE - 1), Err(RequestError::Unsupported));
    assert_eq!(render_budget(0, 1 << 30), Err(RequestError::Unsupported));
}

#[test]
fn overlapping_aliases_pin_the_exact_allocation_until_the_last_unmap() {
    reset();
    let mut vm = resident(4, |_, _| unreachable!());
    assert!(vm.create(0).is_err());
    assert!(vm.create(Word::MAX).is_err());
    let (bo, n) = vm.create(PAGE + 1).unwrap();
    assert_eq!(n, 2 * PAGE);
    let (p, q) = unsafe {
        let p = vm.map(bo, 0, n).unwrap();
        assert_eq!(vm.map(bo, 0, n).unwrap(), p);
        assert_eq!(vm.map(bo, 0, PAGE).unwrap(), p);
        let q = vm.map(bo, PAGE, PAGE).unwrap();
        assert_eq!(p.add(PAGE), q);
        *q = 0xaa;
        assert!(vm.map(bo, 0, 1).is_err());
        (p, q)
    };
    vm.close(bo).unwrap();
    assert!(unsafe { vm.map(bo, 0, PAGE) }.is_err());
    assert!(vm.unmap(p, 3).is_err());
    vm.unmap(p, n).unwrap();
    vm.unmap(p, PAGE).unwrap();
    vm.unmap(p, n).unwrap();
    assert!(vm.unmap(p, n).is_err());
    assert_eq!(unsafe { *q }, 0xaa);
    let (second, _) = vm.create(n).unwrap();
    assert_ne!(bo, second);
    assert!(vm.create(n).is_err());
    vm.unmap(q, PAGE).unwrap();
    let (third, _) = vm.create(n).unwrap();
    assert!(third > second);
    let next = unsafe { vm.map(third, 0, n).unwrap() };
    assert_eq!(next, p);
    assert_eq!(unsafe { *next.add(PAGE) }, 0);
    vm.unmap(next, n).unwrap();
}

#[test]
fn export_pins_one_complete_live_bo_even_after_the_icd_frees_it() {
    reset();
    let mut vm = resident(2, |_, _| unreachable!());
    let (handle, bytes) = vm.create(2 * PAGE).unwrap();
    let p = unsafe { vm.map(handle, 0, bytes).unwrap() };
    let q = unsafe { vm.map(handle, PAGE, PAGE).unwrap() };
    assert!(vm.pin(q as Word, PAGE).is_err());
    assert!(vm.pin(p as Word, PAGE).is_err());
    assert!(vm.pin(p as Word + 1, bytes).is_err());
    let pin = vm.pin(p as Word, bytes).unwrap();
    assert_eq!(pin.local(), p as Word);
    vm.unmap(q, PAGE).unwrap();
    vm.unmap(p, bytes).unwrap();
    assert!(vm.pin(p as Word, bytes).is_err());
    vm.close(handle).unwrap();
    assert!(vm.create(bytes).is_err());
    drop(pin);
    let (another, _) = vm.create(bytes).unwrap();
    vm.close(another).unwrap();
    assert!(vm.drained());
}

#[test]
fn private_syncs_are_typed_monotonic_and_accounted() {
    reset();
    let mut vm = resident(2, |_, _| unreachable!());
    let a = vm.create_sync(Completion::Timeline(3)).unwrap();
    let b = vm.create_sync(Completion::Binary(true)).unwrap();
    assert!(vm.create_sync(Completion::Binary(false)).is_err());
    for x in [
        Completion::Binary(false),
        Completion::Timeline(2),
        Completion::Timeline(3),
    ] {
        assert!(vm.set_sync(a, x).is_err());
    }
    vm.set_sync(a, Completion::Timeline(4)).unwrap();
    vm.set_sync(b, Completion::Binary(false)).unwrap();
    assert_eq!(vm.query_sync(b), Ok(Completion::Binary(false)));
    vm.destroy_sync(a).unwrap();
    assert!(vm.destroy_sync(a).is_err());
    assert!(vm.query_sync(a).is_err());
    assert!(vm.create_sync(Completion::Timeline(0)).unwrap() > b);
}

fn packet() -> Packet {
    Packet {
        context: 7,
        object_count: 1,
        flags: BASE,
        batch_start: 8,
        batch_length: 8,
        objects: REQUEST.objects.as_ptr(),
        points: ptr::null(),
        point_count: 0,
        reserved: 0,
    }
}

#[test]
fn trusted_backend_uses_the_same_pages_for_producer_and_render_vm() {
    let hw = reset();
    let address = std::cell::Cell::new(0);
    let mut vm = resident(4, |root, batch| {
        let local = hw.0.borrow().ppgtt(root, batch);
        assert_eq!(local, address.get() + 8);
        unsafe {
            assert_eq!(*(local as *const u8), 19);
            *(local as *mut u8) = 20;
        }
        Retirement::Retired
    });
    unsafe {
        vm.with_api(|api| {
            assert_eq!(api.version, 3);
            assert_eq!(api.bytes as usize, std::mem::size_of::<Api>());
            let s = api.state;
            let (mut n, mut handle) = (PAGE as u64 - 1, 0);
            assert_eq!((api.create)(s, &mut n, &mut handle), 0);
            assert_eq!((handle, n), (1, PAGE as u64));
            for (o, bytes) in [(0, 0), (n, 1), (1, n), (u64::MAX, 1)] {
                assert!((api.map)(s, handle, o, bytes).is_null());
            }
            let pointer = (api.map)(s, handle, 0, n);
            assert!(!pointer.is_null());
            address.set(pointer as Word);
            *pointer.add(8) = 19;
            let mut sync = SyncOp {
                op: 1,
                handle: 0,
                timeline: 1,
                reserved: 0,
                value: 0,
            };
            assert_eq!((api.sync)(s, &mut sync), 0);
            let points = [
                Point {
                    handle: sync.handle,
                    flags: WAIT,
                    value: 1,
                },
                Point {
                    handle: sync.handle,
                    flags: SIGNAL,
                    value: 2,
                },
            ];
            let req = Packet {
                flags: BASE | TIMELINE_FENCES,
                points: points.as_ptr(),
                point_count: 2,
                ..packet()
            };
            assert_eq!((api.execute)(s, &req), 1);
            assert_eq!(*pointer.add(8), 19);
            sync.op = 4;
            sync.value = 1;
            assert_eq!((api.sync)(s, &mut sync), 0);
            assert_eq!((api.execute)(s, &req), 0);
            sync.op = 3;
            assert_eq!((api.sync)(s, &mut sync), 0);
            assert_eq!((sync.timeline, sync.value), (1, 2));
            sync.op = 2;
            assert_eq!((api.sync)(s, &mut sync), 0);
            assert_eq!((api.wait)(s, handle), 0);
            assert_eq!((api.close)(s, handle), 0);
            assert_eq!((api.wait)(s, handle), -1);
            assert_eq!(*pointer.add(8), 20);
            assert_eq!((api.unmap)(s, pointer, n), 0);
        })
    };
}

#[test]
fn private_api_rejects_bad_shape_and_never_signals_uncertain_work() {
    reset();
    let mut vm = resident(4, |_, _| Retirement::Uncertain(RequestError::Transport));
    vm.create(PAGE).unwrap();
    let id = vm.create_sync(Completion::Binary(false)).unwrap();
    unsafe {
        vm.with_api(|api| {
            let s = api.state;
            assert!((api.execute)(s, ptr::null()) < 0);
            assert!((api.create)(s, ptr::null_mut(), ptr::null_mut()) < 0);
            assert!((api.sync)(s, ptr::null_mut()) < 0);
            for p in [
                Packet {
                    objects: ptr::null(),
                    ..packet()
                },
                Packet {
                    objects: 1usize as *const Binding,
                    ..packet()
                },
                Packet {
                    object_count: u32::MAX,
                    ..packet()
                },
                Packet {
                    point_count: 1,
                    ..packet()
                },
                Packet {
                    reserved: 1,
                    ..packet()
                },
                Packet {
                    context: 1,
                    ..packet()
                },
            ] {
                assert_eq!((api.execute)(s, &p), -1);
            }
            let point = Point {
                handle: id,
                flags: SIGNAL,
                value: 0,
            };
            let req = Packet {
                flags: BASE | FENCE_ARRAY,
                points: &point,
                point_count: 1,
                ..packet()
            };
            assert_eq!((api.execute)(s, &req), -3);
            assert_eq!((api.wait)(s, 1), -3);
            assert_eq!((api.close)(s, 1), -3);
        })
    };
    assert_eq!(vm.query_sync(id), Err(RequestError::Transport));
    assert!(vm.set_sync(id, Completion::Binary(true)).is_err());
    assert!(vm.create(PAGE).is_err());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "resident-icd.rs"]
mod icd;

#[test]
fn producer_handles_and_syncs_are_private_with_a_shared_residency_limit() {
    reset();
    let mut vm = resident(2, |_, _| unreachable!());
    let mut other = resident(2, |_, _| unreachable!());
    let mut a = crate::mesa::Client::default();
    let mut b = crate::mesa::Client::default();
    let (first, sync, p) = vm.with_client(&mut a, |vm| {
        let (bo, len) = vm.create(PAGE).unwrap();
        vm.upload(bo, 0, &[0x5a]).unwrap();
        let p = unsafe { vm.map(bo, 0, len).unwrap() };
        let sync = vm.create_sync(Completion::Timeline(4)).unwrap();
        (bo, sync, p)
    }).unwrap();
    assert!(!vm.drained());
    assert!(other.with_client(&mut a, |_| unreachable!()).is_err());
    vm.with_client(&mut b, |vm| {
        assert!(vm.close(first).is_err());
        assert!(vm.query_sync(sync).is_err());
        assert!(vm.pin(p as usize, PAGE).is_err());
        assert!(vm.unmap(p, PAGE).is_err());
        let (bo, len) = vm.create(PAGE).unwrap();
        assert_eq!(bo, first);
        assert_eq!(vm.create_sync(Completion::Timeline(9)).unwrap(), sync);
        assert!(vm.create(PAGE).is_err());
        let q = unsafe { vm.map(bo, 0, len).unwrap() };
        assert_ne!(q, p);
        assert_eq!(unsafe { *q }, 0);
        vm.unmap(q, len).unwrap();
        vm.close(bo).unwrap();
    }).unwrap();
    vm.with_client(&mut a, |vm| {
        assert_eq!(unsafe { *p }, 0x5a);
        assert_eq!(vm.query_sync(sync), Ok(Completion::Timeline(4)));
        vm.unmap(p, PAGE).unwrap();
        vm.close(first).unwrap();
        vm.destroy_sync(sync).unwrap();
    }).unwrap();
    assert!(a.drained());
    assert!(!b.drained() && !vm.drained());
    vm.with_client(&mut b, |vm| {
        assert_eq!(vm.query_sync(sync), Ok(Completion::Timeline(9)));
        vm.destroy_sync(sync).unwrap();
    }).unwrap();
    assert!(b.drained() && vm.drained() && other.drained());
}

#[test]
fn device_only_grants_survive_exporter_release_and_never_map_into_the_importer() {
    use crate::mesa::{abi::Resource, Client};
    let hw = reset();
    let mut vm = resident(1, |root, batch| {
        assert_ne!(hw.0.borrow().ppgtt(root, batch), 0);
        Retirement::Retired
    });
    let (mut producer, mut consumer) = (Client::default(), Client::default());
    let grant = vm.with_client(&mut producer, |vm| {
        let (bo, _) = vm.create(PAGE).unwrap();
        assert!(vm.export_device(0, PAGE, 1).is_err());
        assert!(vm.export_device(bo, PAGE - 1, 1).is_err());
        assert!(vm.export_device(bo, PAGE, 0).is_err());
        assert!(vm.export_device(bo, PAGE, 3).is_err());
        let grant = vm.export_device(bo, PAGE, 1).unwrap();
        vm.close(bo).unwrap();
        grant
    }).unwrap();
    assert!(producer.drained());
    assert_eq!(vm.buffer_memory().unwrap().live, 1);
    let mut other = resident(1, |_, _| unreachable!());
    assert!(other.authorize(1, &grant).is_err());
    vm.with_client(&mut consumer, |vm| {
        vm.authorize(1, &grant).unwrap();
        drop(grant);
        let mut request = Resource { id: 1, op: 1, bytes: PAGE as u64, memory_type: 0, handle: 0 };
        unsafe { vm.with_api(|api| {
            let mut wrong = Resource { memory_type: 1, ..request };
            assert_ne!((api.resource)(api.state, &mut wrong), 0);
            assert_eq!((api.resource)(api.state, &mut request), 0);
        }) };
        vm.revoke(1);
        let imported = request.handle;
        assert!(unsafe { vm.map(imported, 0, PAGE) }.is_err());
        assert!(vm.export_device(imported, PAGE, 1).is_err());
        assert!(vm.create(PAGE).is_err());
        let batch = Binding::new(imported, PAGE, ADDRESS_48 | PINNED, PAGE);
        assert_eq!(vm.execute(&ExecBuffer { objects: &[batch], ..REQUEST }), Ok(Outcome::Complete));
        vm.close(imported).unwrap();
    }).unwrap();
    assert!(consumer.drained() && vm.drained());
    assert_eq!(vm.buffer_memory().unwrap().live, 0);
}

#[test]
fn private_memory_grants_alias_only_the_authorized_bo_and_survive_detach() {
    use crate::mesa::{abi::Resource, Client};
    let hw = reset();
    let shared = std::cell::Cell::new(0);
    let mut vm = resident(2, |root, batch| {
        let address = hw.0.borrow().ppgtt(root, batch);
        assert_eq!(address, shared.get() + 8);
        unsafe {
            assert_eq!(*(address as *const u8), 0x44);
            *(address as *mut u8) = 0x72;
        }
        Retirement::Retired
    });
    let mut other = resident(2, |_, _| unreachable!());
    let (mut a, mut b) = (Client::default(), Client::default());
    let (source, p, grant) = vm.with_client(&mut a, |vm| {
        let (source, _) = vm.create(PAGE).unwrap();
        let p = unsafe { vm.map(source, 0, PAGE).unwrap() };
        shared.set(p as Word);
        assert!(vm.export(p as Word, PAGE - 1, 2).is_err());
        assert!(vm.export(p as Word, PAGE, 3).is_err());
        let grant = vm.export(p as Word, PAGE, 2).unwrap();
        vm.authorize(11, &grant).unwrap();
        (source, p, grant)
    }).unwrap();
    assert!(other.authorize(11, &grant).is_err());
    let query = |api: &Api, request: &mut Resource| unsafe { (api.resource)(api.state, request) };
    let (imported, alias) = vm.with_client(&mut b, |vm| {
        let (own, _) = vm.create(PAGE).unwrap();
        assert_eq!(source, own);
        assert!(vm.create(PAGE).is_err());
        let mut q = Resource { id: 11, ..Default::default() };
        assert_ne!(unsafe { vm.with_api(|api| query(api, &mut q)) }, 0);
        vm.authorize(11, &grant).unwrap();
        assert!(vm.authorize(11, &grant).is_err());
        assert!(vm.authorize(0, &grant).is_err());
        let handle = unsafe { vm.with_api(|api| {
            assert_eq!(query(api, &mut q), 0);
            assert_eq!((q.memory_type, q.bytes), (2, PAGE as u64));
            let mut request = Resource {
                id: 11, op: 1, bytes: PAGE as u64, memory_type: 1, handle: 0,
            };
            for (bytes, memory_type) in [(0,1), (q.bytes-1,1), (q.bytes,2), (q.bytes,32)] {
                assert_ne!(query(api, &mut Resource { bytes, memory_type, ..request }), 0);
            }
            assert_eq!(query(api, &mut request), 0);
            assert_ne!(request.handle, own);
            let mut again = Resource { handle: 0, ..request };
            assert_eq!(query(api, &mut again), 0);
            assert_eq!(again.handle, request.handle);
            request.handle
        }) };
        let alias = unsafe { vm.map(handle, 0, PAGE).unwrap() };
        assert_eq!(alias, p);
        let memory = vm.buffer_memory().unwrap();
        assert_eq!((memory.live, memory.peak, memory.reserved), (2, 2, 2));
        unsafe { *alias.add(8) = 0x44; }
        vm.revoke(11);
        let mut denied = Resource { id: 11, ..Default::default() };
        assert_ne!(unsafe { vm.with_api(|api| query(api, &mut denied)) }, 0);
        (handle, alias)
    }).unwrap();
    drop(grant);
    vm.with_client(&mut a, |vm| {
        assert_eq!(unsafe { *p.add(8) }, 0x44);
        vm.unmap(p, PAGE).unwrap();
        vm.revoke(11);
        vm.close(source).unwrap();
    }).unwrap();
    assert!(a.drained());
    vm.with_client(&mut b, |vm| {
        let batch = Binding::new(imported, PAGE, ADDRESS_48 | PINNED, PAGE);
        assert_eq!(vm.execute(&ExecBuffer { objects: &[batch], ..REQUEST }), Ok(Outcome::Complete));
        assert_eq!(unsafe { *alias.add(8) }, 0x72);
        vm.close(imported).unwrap();
        assert!(vm.create(PAGE).is_err());
        assert_eq!(vm.buffer_memory().unwrap().live, 2);
        vm.unmap(alias, PAGE).unwrap();
        assert_eq!(vm.buffer_memory().unwrap().live, 1);
        let (new, _) = vm.create(PAGE).unwrap();
        let next = unsafe { vm.map(new, 0, PAGE).unwrap() };
        assert_eq!(unsafe { *next.add(8) }, 0);
        vm.unmap(next, PAGE).unwrap();
        vm.close(new).unwrap();
        vm.close(1).unwrap();
    }).unwrap();
    assert!(b.drained() && vm.drained());
    let memory = vm.buffer_memory().unwrap();
    assert_eq!((memory.live, memory.peak, memory.reserved), (0, 2, 2));
}
