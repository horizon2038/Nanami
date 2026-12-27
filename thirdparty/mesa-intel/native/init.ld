/* dlopen must not run C++ constructors before Nanami supplies its heap.
 * Give the static driver and the host observer the same startup path. */
SECTIONS {
    .data.nn_constructors : {
        nn_init_start = .;
        KEEP(*(.init_array .init_array.*))
        nn_init_end = .;
    }
}
