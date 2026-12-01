
#include <piece.h>
#include <s1c33cpu.h>
#include <piecezl.h>

#define DATATOP 0x102c00
#define WORKS ((void *)0x139000)
#define EXTBUFF ((unsigned char *)0x138000)
#define EXTSIZE 0x0400

// crc32.c
unsigned long calcrc( void *c, unsigned n );
void calcrc_init( void );

unsigned long crc32v;
unsigned long declen;
char nores;

static unsigned short *fwrtp;


#define LEDOFF (*(unsigned char *)0x402d1 |= 0x28)
#define LEDON  (*(unsigned char *)0x402d1 &= 0xd7)
#define LEDREV (*(unsigned char *)0x402d1 |= 0x28)

int flash_erase( volatile unsigned short *sp )
{
	volatile unsigned short *c1p = (unsigned short *)(0xc00000 + 0x5555*2);
	volatile unsigned short *c2p = (unsigned short *)(0xc00000 + 0x2aaa*2);
#if 0
	static void *va[16];
	static int vn = 0;
	va[(vn++)&15] = sp;
	return 0;
#endif
	*c1p = 0xaa;
	*c2p = 0x55;
	*c1p = 0x80;
	*c1p = 0xaa;
	*c2p = 0x55;
	if ( sp == NULL ) {
		*c1p = 0x10;	// 0x10 : chip erase
	}
	else {
		*sp = 0x30;		// 0x30 : sector erase
//		*sp = 0x50;		// 0x50 : block erase
	}

//	LEDON;
	{
		int i;
		for ( i = 0; i < 8; i++ ) {
			unsigned short a;
			int n=100*1000;
			while ( *sp != 0xffff ) {
				if ( --n < 0 ) {
					LEDOFF;
					return 1;
				}
			}
			a = *sp++;
		}
	}
//	LEDOFF;

	return 0;
}



int flash_write( unsigned short *sp, unsigned len )
{
	volatile unsigned short *wp = fwrtp;
	volatile unsigned short *c1p = (unsigned short *)(0xc00000+0x5555*2);
	volatile unsigned short *c2p = (unsigned short *)(0xc00000+0x2aaa*2);

//	LEDON;
	do {
		unsigned short d = *sp++;
		if ( d != 0xffff && d != *wp ) {
			//*c1p = 0xf0;
			*c1p = 0xaa;
			*c2p = 0x55;
			*c1p = 0xa0;
			*wp  = d;
			asm( "nop" );
#if 0
			{
				unsigned short an, ao = *wp;
				while ( 1 ) {
					an = *wp;
					if ( !( ( an ^ ao ) & 0x40 ) ) break;
					ao = an;
				}
			}
#else
			while ( (d ^ *wp) & 0x80 );
#endif
			//*c1p = 0xf0;
		}
		wp++;
	} while ( --len );
//	LEDOFF;

	return 0;
}

#if 0
static int check_same( unsigned short *sp, int len )
{
	unsigned short *wp = fwrtp;

	do {
		if ( *wp++ != *sp++ ) break;
	} while ( --len );

	return len;
}
#else
#define check_same(a,b) 1
#endif

#if 1
static int check_erase( unsigned short *sp )
{
	int len = 0x1000/2;

	do {
		if ( *sp++ != 0xffff ) break;
	} while ( --len );

	return len;
}
#else
#define check_erase(a) 1
#endif

static void DecodeProc0( zlibIO *zi )
{
	int n = zi->ptr - zi->ptr0;

	crc32v = calcrc( zi->ptr0, n );
	declen += n;

	zi->ptr = zi->ptr0;
}


static void DecodeProc1( zlibIO *zi )
{
	int n = zi->ptr - zi->ptr0;

	n >>= 1;

	if ( check_same( (unsigned short *)zi->ptr0, n ) ) {
		if ( ((int)fwrtp & 0xfff) == 0 ) {
			if ( check_erase( fwrtp ) ) {
				flash_erase( fwrtp );
			}
		}
		flash_write( (unsigned short *)zi->ptr0, n );
	}

	fwrtp += n;

	zi->ptr = zi->ptr0;
}

static int dummy( zlibIO *zi )
{
	return 0xff;
}

static void nmi_off( void )
{
	*(volatile unsigned char *)0x40170 = 0x80;
	*(volatile unsigned char *)0x40171 = 0x00;
}


// pfiedit: D12 "Set Mode" without SoftConnect (as disconnect_USB() of the kernel does)
#define D12_COMMAND ((volatile unsigned char *)0x400004)
#define D12_DATA ((volatile unsigned char *)0x400000)

// pfiedit: what ku writes over the 'X' of the image header when the flash has been written. The string
// tells pfiedit that this ku does so (the SDK's ku.srf does not).
#define PFIEDIT_DONE_MARK 'D'
// pfiedit: what pfiedit puts into resv2 of the image header ("PFED" in memory).
#define PFIEDIT_KU_MAGIC 0x44454650UL
__attribute__((used)) const char pfiedit_ku_features[] = "pfiedit-ku:done-mark";

static void usb_soft_disconnect( void )
{
	*D12_COMMAND = 0xf3;		// Set Mode
	*D12_DATA = 0x00;		// configuration: SoftConnect off
	*D12_DATA = 0x40 | 0x0b;	// clock: SET_TO_ONE | 4 MHz
}

int FlashWrite( int mode )
{
	pffsFileHEADER *pfh = (pffsFileHEADER *)DATATOP;
	unsigned long *datap;
	zlibIO Zin, Zout;
#if 0
	DISABLE;
	datap = (unsigned long *)0xc20000;
	do {
		flash_erase( (unsigned short *)datap );
		datap += 0x1000/4;
	} while ( datap < (unsigned long *)0xc80000 );
	ENABLE;
	return 0;
#endif
	//pceUSBDisconnect();

	if ( pfh->mark != 'X' ) {
		return 2;
	}

	// pfiedit: this ku only writes images sent by pfiedit, which puts PFIEDIT_KU_MAGIC into the reserved
	// field of the header (ppack -e leaves it 0). It is not meant for WinPKu or other tools.
	if ( pfh->resv2 != PFIEDIT_KU_MAGIC ) {
		return 3;
	}
	// pfiedit: mode 0 only checks the header (when ku starts)
	if ( mode == 0 ) {
		return 0;
	}

	nores = ( pfh->top_adrs >= 0xc10000 );

	datap = (unsigned long *)(((unsigned)pfh) + pfh->ofs_data);

	if ( mode == 1 ) {
		calcrc_init();

		Zin.ptr = (unsigned char *)(datap+2);
		Zin.ptre = (unsigned char *)-1;
		Zin.fn.fil = dummy;

		Zout.ptr0 = EXTBUFF;
		Zout.ptr = EXTBUFF;
		Zout.ptre = EXTBUFF + EXTSIZE;
		Zout.fn.fls = DecodeProc0;

		declen = 0;
		pceZlibExpand( &Zin, &Zout, WORKS );

		if ( declen != datap[0] || crc32v != datap[1] ) return 1;

		return 0;
	}

	fwrtp = (unsigned short *)pfh->top_adrs;

	DISABLE;
	LEDOFF;
	nmi_off();

	// pfiedit: when the kernel is rewritten, drop the USB connection before writing (SoftConnect off on
	// the D12), so that the host sees the device leave. Restarting by jumping to the reset vector does not
	// reset the D12, and otherwise the host may keep talking to a device that no longer knows its address.
	if ( !nores ) usb_soft_disconnect();


	Zin.ptr = (unsigned char *)(datap+2);
	Zin.ptre = (unsigned char *)-1;
	Zin.fn.fil = dummy;

	Zout.ptr0 = EXTBUFF;
	Zout.ptr = EXTBUFF;
	Zout.ptre = EXTBUFF + EXTSIZE;
	Zout.fn.fls = DecodeProc1;

	pceZlibExpand( &Zin, &Zout, WORKS );

	// pfiedit: mark the image in SRAM as written, so that pfiedit can tell that ku has finished even when
	// the flash already held the same data (a forced write) and when the device does not restart.
	pfh->mark = PFIEDIT_DONE_MARK;

	if ( nores ) {
		ENABLE;
	}
	else {
#if 1
		// ‹^Ž—ƒŠƒZƒbƒg
		// pfiedit: jump to the reset vector in C (the LLVM assembler has no xld.w)
		((void (*)(void))0xc00000)();
#else
		while (1) {
			int i;
			for ( i = 0; i < 1000*66; i++ ) LEDOFF;
			for ( i = 0; i < 1000*33; i++ ) LEDON;
		}
#endif
	}

	return 0;
}



