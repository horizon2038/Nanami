#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/proc_meminfo.rs"]
mod proc_meminfo;

#[test]
fn pressure_readers_get_live_available_memory_without_invented_cache() {
    let (bytes, used) = proc_meminfo::format(8 << 30, 3 << 30);
    assert_eq!(
        std::str::from_utf8(&bytes[..used]).unwrap(),
        "MemTotal:       8388608 kB\nMemFree:        3145728 kB\nMemAvailable:   3145728 kB\n"
    );
}

#[test]
fn zero_unaligned_large_and_inconsistent_counts_remain_parseable_and_bounded() {
    for (total, free) in [(0, 0), (4097, 2049), (1024, 8192), (usize::MAX, usize::MAX)] {
        let (bytes, used) = proc_meminfo::format(total, free);
        let text = std::str::from_utf8(&bytes[..used]).unwrap();
        let rows: Vec<_> = text
            .lines()
            .map(|line| {
                let fields: Vec<_> = line.split_whitespace().collect();
                assert_eq!(fields.len(), 3);
                assert_eq!(fields[2], "kB");
                fields[1].parse::<usize>().unwrap()
            })
            .collect();
        assert_eq!(
            rows,
            [total / 1024, free.min(total) / 1024, free.min(total) / 1024]
        );
        assert!(used < bytes.len());
        assert_eq!(bytes[used], 0);
    }
}
