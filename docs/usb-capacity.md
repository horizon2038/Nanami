# USB capacity

`dd` copies the image's partition table and ext2 size unchanged. Writing a
2-GiB image to a 32-GB USB drive does not expand either of them.

With the VM stopped, create an expanded image before writing it. On macOS,
install `e2fsprogs` with Homebrew, then run:

```sh
python3 tools/expand-image.py \
  --image thirdparty/debian/build-desktop/nanami-debian.img \
  --device /dev/diskN \
  --output thirdparty/debian/build-desktop/nanami-debian-usb.img
```

Replace `/dev/diskN` with the **whole USB disk**, verified with `diskutil list`.
The command only reads its capacity; it does not write to the USB drive.
Write the resulting `nanami-debian-usb.img` using your usual `dd` procedure.
All existing data on that destination USB drive will be replaced by `dd`.

For a file-backed VM disk, use `--size-mib 8192` instead of `--device`.
The original image is retained. Existing output files are refused. Both GPT
copies, the protective MBR, the root partition, and ext2 are expanded; the EFI
partition and filesystem contents are preserved. Intermediate files are
temporary and sparse where the host filesystem supports holes.

This is an offline operation, not automatic resizing during Nanami boot.
