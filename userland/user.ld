OUTPUT_FORMAT(elf64-x86-64)
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)

SECTIONS
{
    . = 0x8000004000;
    .text ALIGN(4096) : {
        KEEP(*(.text._start))
        *(.text .text.* .ltext .ltext.*)
    }
    .rodata ALIGN(4096) : {
        *(.rodata .rodata.* .lrodata .lrodata.*)
    }
    .got ALIGN(4096) : {
        *(.got .got.* .got.plt)
    }
    .data ALIGN(4096) : {
        *(.data .data.* .ldata .ldata.* .data.rel.ro .data.rel.ro.* .got .got.* .got.plt)
    }
    .bss ALIGN(4096) : {
        *(.bss .bss.* .lbss .lbss.*)
        *(COMMON)
    }
    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .comment .note .note.* .gnu.*) }
}
