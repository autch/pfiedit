
#include <piece.h>
#include <string.h>

/* ////////////////////////////////////////////////////////////////////////////

	Piece
	○アプリケーション・ヘッダー
	○スタート・アップ

	v0.10 2001.04.01 by MIO.H
	v0.11 2001.04.14 by MIO.H

//////////////////////////////////////////////////////////////////////////// */

extern unsigned char __START_DEFAULT_BSS[];
extern unsigned char __SIZEOF_DEFAULT_BSS[];

extern void pceAppInit( void );
extern void pceAppProc( int cnt );

static void pceAppInit00( void );

/* pfiedit: "used" keeps the header, which only the kernel refers to (by address) */
__attribute__((used)) static const pceAPPHEAD pceAppHead = {
	APPSIG_OLD,
	VERSION(0,11),	// for debug 2001/11/10
	0,
	pceAppInit00,
	pceAppProc
};

static void pceAppInit00( void )
{
	// bss領域をゼロクリアします
	memset( __START_DEFAULT_BSS, 0, __SIZEOF_DEFAULT_BSS );
	pceAppInit();
}

