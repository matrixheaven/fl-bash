"""Read counters for a known child or caller. No third-party Python packages."""

import ctypes as c
from ctypes.wintypes import DWORD, HANDLE, WCHAR

kernel = c.WinDLL("kernel32", use_last_error=True)
kernel.OpenProcess.restype = HANDLE
kernel.CreateToolhelp32Snapshot.restype = HANDLE
u64 = c.c_uint64


def check(ok):
    if not ok:
        raise c.WinError(c.get_last_error())


class Process(c.Structure):
    _fields_ = [
        ("length", DWORD),
        ("usage", DWORD),
        ("pid", DWORD),
        ("heap", c.c_size_t),
        ("module", DWORD),
        ("threads", DWORD),
        ("parent", DWORD),
        ("priority", c.c_long),
        ("flags", DWORD),
        ("exe", WCHAR * 260),
    ]


def counters(pid):
    # PROCESS_MEMORY_COUNTERS_EX has a pair of DWORDs followed by nine SIZE_Ts.
    memory = (c.c_size_t * 10)()
    handles = DWORD()
    snapshot = HANDLE(kernel.CreateToolhelp32Snapshot(2, 0))
    check(snapshot.value != HANDLE(-1).value)
    try:
        entry = Process(c.sizeof(Process))
        check(kernel.Process32FirstW(snapshot, c.byref(entry)))
        while entry.pid != pid:
            check(kernel.Process32NextW(snapshot, c.byref(entry)))
    finally:
        kernel.CloseHandle(snapshot)
    handle = HANDLE(kernel.OpenProcess(0x410, 0, pid))
    check(handle.value)
    try:
        check(kernel.K32GetProcessMemoryInfo(handle, memory, c.sizeof(memory)))
        check(kernel.GetProcessHandleCount(handle, c.byref(handles)))
        return {
            "threads": entry.threads,
            "handles": handles.value,
            "working_set": memory[2],
            "private_bytes": memory[9],
        }
    finally:
        kernel.CloseHandle(handle)


def gone(pid):
    handle = HANDLE(kernel.OpenProcess(0x100000, 0, pid))
    if not handle:
        return c.get_last_error() == 87
    try:
        return kernel.WaitForSingleObject(handle, 1000) == 0
    finally:
        kernel.CloseHandle(handle)


def machine(root):
    # MEMORYSTATUSEX. All quantities returned here are bytes.
    ram = (u64 * 8)(64)
    available, total, free = u64(), u64(), u64()
    check(kernel.GlobalMemoryStatusEx(ram))
    check(
        kernel.GetDiskFreeSpaceExW(
            root, c.byref(available), c.byref(total), c.byref(free)
        )
    )
    return {
        "ram": ram[1],
        "available": ram[2],
        "volume": total.value,
        "volume_free": free.value,
        "caller_free": available.value,
    }
