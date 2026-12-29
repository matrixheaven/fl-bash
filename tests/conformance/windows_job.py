"""Run one Windows conformance case with ownership of its process tree."""

import _winapi as win
from contextlib import ExitStack
import ctypes as c
from ctypes import wintypes as w
import math
import msvcrt
import os
import subprocess
import time


def api(name, result, *args):
    fn = getattr(kernel, name)
    fn.restype = result
    fn.argtypes = args
    return fn


class BasicLimits(c.Structure):
    _fields_ = [
        ("process_time", c.c_longlong), ("job_time", c.c_longlong), ("flags", w.DWORD),
        ("min_working", c.c_size_t), ("max_working", c.c_size_t), ("processes", w.DWORD),
        ("affinity", c.c_size_t), ("priority", w.DWORD), ("scheduling", w.DWORD),
    ]


class ExtendedLimits(c.Structure):
    _fields_ = [("basic", BasicLimits), ("io_counters", c.c_ulonglong * 6),
                ("memory_limits", c.c_size_t * 4)]


class Accounting(c.Structure):
    _fields_ = [("times", c.c_longlong * 4), ("faults", w.DWORD), ("total", w.DWORD),
                ("active", w.DWORD), ("terminated", w.DWORD)]


kernel = c.WinDLL("kernel32", use_last_error=True)
create_job = api("CreateJobObjectW", w.HANDLE, w.LPVOID, w.LPCWSTR)
set_job = api("SetInformationJobObject", w.BOOL, w.HANDLE, w.INT, w.LPVOID, w.DWORD)
query_job = api("QueryInformationJobObject", w.BOOL, w.HANDLE, w.INT, w.LPVOID,
                w.DWORD, c.POINTER(w.DWORD))
assign = api("AssignProcessToJobObject", w.BOOL, w.HANDLE, w.HANDLE)
terminate = api("TerminateJobObject", w.BOOL, w.HANDLE, w.UINT)
resume = api("ResumeThread", w.DWORD, w.HANDLE)

CREATE_SUSPENDED = 0x4
JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000
JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION = 1
JOB_OBJECT_EXTENDED_LIMIT_INFORMATION = 9


def checked(result):
    if not result:
        raise c.WinError(c.get_last_error())
    return result


def stop_descendants(job):
    accounting = Accounting()

    def active():
        checked(query_job(job, JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION,
                          c.byref(accounting), c.sizeof(accounting), None))
        return accounting.active

    if active():
        checked(terminate(job, 1))
        deadline = time.monotonic() + 5
        while active():
            if time.monotonic() >= deadline:
                raise TimeoutError("conformance case process tree did not exit")
            time.sleep(0.01)
        return True
    return False


def run_case(argv, cwd, env, stdout, stderr, timeout, *, stdin=None, require_empty=False):
    with ExitStack() as cleanup:
        job = checked(create_job(None, None))
        cleanup.callback(win.CloseHandle, job)
        limits = ExtendedLimits()
        limits.basic.flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        checked(set_job(job, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, c.byref(limits), c.sizeof(limits)))
        # Explicit inheritance keeps the job handle in the runner. If the runner
        # is forcibly stopped, Windows closes it and terminates the whole tree.
        with ExitStack() as streams:
            if stdin is None:
                stdin = streams.enter_context(open(os.devnull, "rb"))
            current = win.GetCurrentProcess()
            handles = []
            for file in (stdin, stdout, stderr):
                handle = win.DuplicateHandle(current, msvcrt.get_osfhandle(file.fileno()),
                                             current, 0, True, win.DUPLICATE_SAME_ACCESS)
                streams.callback(win.CloseHandle, handle)
                handles.append(handle)
            info = subprocess.STARTUPINFO(
                dwFlags=win.STARTF_USESTDHANDLES, hStdInput=handles[0],
                hStdOutput=handles[1], hStdError=handles[2], lpAttributeList={"handle_list": handles},
            )
            process, thread, _, _ = win.CreateProcess(
                argv[0], subprocess.list2cmdline(argv), None, None, True,
                CREATE_SUSPENDED, env, str(cwd), info,
            )
            cleanup.callback(win.CloseHandle, process)
            cleanup.callback(win.CloseHandle, thread)
            # Git for Windows' launcher can fork before Popen returns.
            # Assign while suspended so even its first descendant belongs to the job.
            try:
                checked(assign(job, process))
            except BaseException:
                win.TerminateProcess(process, 1)
                win.WaitForSingleObject(process, 5000)
                raise
        try:
            checked(resume(thread) != 0xffffffff)
            if win.WaitForSingleObject(process, math.ceil(timeout * 1000)) == win.WAIT_TIMEOUT:
                return "TIMEOUT"
            status = win.GetExitCodeProcess(process)
        finally:
            had_descendants = stop_descendants(job)
        if require_empty and had_descendants:
            raise AssertionError(f"processes still running after {argv!r}")
        return status
