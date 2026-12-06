# USB capacity

Keep the distributed `.img` small. Write it to the USB normally, then expand
the **USB itself**, not the image. No USB-sized image or filesystem copy is
created on the Mac.

Back up important data first. `dd` replaces the destination disk's contents.
Stop any VM using the USB and identify the **whole external USB disk** with
`diskutil list`; never select the Mac's internal disk or a partition.
Write the entire image: do not limit `dd` with `count` or use `conv=sparse`
when flashing a physical USB disk.

After flashing, on macOS:

```sh
brew install e2fsprogs

# Preview only: replace diskN with the verified USB disk number.
sudo python3 tools/expand-usb.py --device /dev/diskN

# Check the displayed device/size, then apply to that USB.
sudo python3 tools/expand-usb.py --device /dev/diskN --apply

diskutil eject /dev/diskN
```

The tool refuses internal disks, non-whole disks, non-512-byte logical sectors,
unsupported filesystems, and unexpected partition layouts. It requires a
successful non-forced unmount and refuses disks still open by another process.
It checks ext2, extends the Nanami root partition, relocates the backup GPT,
updates the protective MBR,
and grows ext2 in place. The EFI partition and root partition start are
unchanged. Reconnect or boot Nanami afterward to reread the partition table.

Filesystem operations use the raw device, with aligned libext2fs I/O. A small
helper is compiled using macOS Command Line Tools and loaded only into the
e2fsprogs child processes. Every raw-device `fsync` issues
`DKIOCSYNCHRONIZECACHE`; synchronization is not disabled. Missing helper loading
or unsupported disk synchronization is an error. The helper and temporary
directory are removed after use. Stage messages, resize progress bars and
elapsed resize time are printed; no USB-sized temporary file is created.

A small GPT metadata backup is saved under `out/usb-resize/` (override with
`--backup PATH`). **This is not a backup of filesystem contents.** Keep the USB
connected until completion. If interrupted or an error is reported after
writing begins, do not boot the USB or restore the old, smaller partition table
blindly: the filesystem may already extend beyond it. Preserve the metadata
backup and repair the filesystem before reuse.

This is an offline macOS operation, not automatic expansion at Nanami boot.
Plain 32-bit ext2 limits still apply; ext3/ext4 features are refused.

The updated ext2-server supports descriptor tables larger than 32 groups.
Build and flash an image containing this version **before** expanding a large
USB; older servers may refuse to mount an expanded filesystem.
