# ku: the kernel updater of the P/ECE SDK (sysdev/ku), rebuilt with the LLVM S1C33 toolchain.
#
# The result is committed as crates/piece-usb/firmware/ku.elf and bundled into pfiedit, so building this
# is only needed after changing the sources. Run `make C33HOME=/path/to/llvm-c33` (the directory that
# contains build/bin and sysroot/s1c33-none-piece).

C33HOME ?= $(HOME)/src/llvm-c33
BIN     := $(C33HOME)/build/bin
SYSROOT := $(C33HOME)/sysroot/s1c33-none-piece

CC      := $(BIN)/clang --sysroot=$(SYSROOT)
LD      := $(BIN)/ld.lld
NM      := $(BIN)/llvm-nm
STRIP   := $(BIN)/llvm-strip

# -Os: the program must end below 0x102c00, where pfiedit places the update image (DATATOP in fwr.c).
# The sources are old-style C, so warnings are not shown.
CFLAGS  := -Os -Wno-everything -I.

OUT     := ../../crates/piece-usb/firmware/ku.elf
# boot.c holds the application header, which piece.ld places at 0x100000 when it comes from *crt0.o.
OBJS    := ku_crt0.o kumain.o fwr.o inflate.o doprnt.o crc32.o
LIBS    := $(SYSROOT)/lib/libpceapi.a $(SYSROOT)/lib/libc.a $(SYSROOT)/lib/libclang_rt.builtins-s1c33.a

all: $(OUT)

ku_crt0.o: boot.c
	$(CC) $(CFLAGS) -c $< -o $@

%.o: %.c
	$(CC) $(CFLAGS) -c $< -o $@

ku.elf: $(OBJS)
	$(LD) -T $(C33HOME)/tools/piece.ld -Map ku.map -o $@ $(OBJS) $(LIBS)
	@end=$$($(NM) $@ | awk '$$3 == "__END_DEFAULT_BSS" { print $$1 }'); \
	if [ $$((0x$$end)) -gt $$((0x102c00)) ]; then \
		echo "ku ends at 0x$$end, past the image area at 0x102c00" >&2; rm -f $@; exit 1; \
	fi

$(OUT): ku.elf
	$(STRIP) -o $@ $<

clean:
	rm -f *.o ku.elf ku.map

.PHONY: all clean
