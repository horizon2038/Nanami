#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    crate::boot_display::write(format_args!("PANIC: {info}"));
    crate::serial_println!("[Nanami][ PANIC] {}", info);
    loop {
        core::hint::spin_loop();
    }
}
