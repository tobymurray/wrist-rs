/* What the oracle calls: FatFs's functions over static objects, so the Rust side passes only
   plain values. The disk functions are the Rust side's. */

#include "ff.h"

PARTITION VolToPart[FF_VOLUMES] = {{0, 1}};

static FATFS fs;
static FIL files[4];
static BYTE work[FF_MAX_SS * 16];

int oracle_format(int partitioned, DWORD au) {
	VolToPart[0].pt = partitioned ? 1 : 0;
	if (partitioned) {
		LBA_t plist[] = {100, 0, 0, 0};
		FRESULT r = f_fdisk(0, plist, work);
		if (r != FR_OK) return r;
	}
	MKFS_PARM opt = {(BYTE)(FM_EXFAT | (partitioned ? 0 : FM_SFD)), 0, 0, 0, au};
	return f_mkfs("", &opt, work, sizeof work);
}

void oracle_partition(int pt) { VolToPart[0].pt = (BYTE)pt; }
int oracle_mount(void) { return f_mount(&fs, "", 1); }
int oracle_unmount(void) { return f_mount(0, "", 0); }
int oracle_mkdir(const char* path) { return f_mkdir(path); }
int oracle_unlink(const char* path) { return f_unlink(path); }
int oracle_rename(const char* from, const char* to) { return f_rename(from, to); }
int oracle_setlabel(const char* label) { return f_setlabel(label); }
int oracle_open(int slot, const char* path, BYTE mode) { return f_open(&files[slot], path, mode); }
int oracle_close(int slot) { return f_close(&files[slot]); }
int oracle_expand(int slot, QWORD len) { return f_expand(&files[slot], len, 1); }

int oracle_write(int slot, const void* data, UINT len) {
	UINT done;
	FRESULT r = f_write(&files[slot], data, len, &done);
	if (r == FR_OK && done != len) return 100; /* the volume is full */
	return r;
}

int oracle_read(int slot, void* data, UINT len, UINT* done) {
	return f_read(&files[slot], data, len, done);
}
