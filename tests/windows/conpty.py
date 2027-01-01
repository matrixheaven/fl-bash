"""Minimal ConPTY session for Windows black-box tests."""

import _winapi as win
from contextlib import ExitStack, contextmanager
import ctypes as c
from ctypes import wintypes as w
import msvcrt
import os
import re
import subprocess
import threading
import time

k = c.WinDLL("kernel32", use_last_error=True)
handle = w.HANDLE
pointer = c.c_void_p
size = c.c_size_t


def test_path(*directories):
    """Keep the isolated PATH. Only include tools explicitly staged for this test."""
    tools = os.environ.get("FSH_TEST_BIN")
    return os.pathsep.join(([os.path.abspath(tools)] if tools else []) + [str(p) for p in directories])


class Coord(c.Structure):
    _fields_ = [("x", w.SHORT), ("y", w.SHORT)]


class StartupInfo(c.Structure):
    _fields_ = [
        ("cb", w.DWORD), ("reserved", w.LPWSTR), ("desktop", w.LPWSTR), ("title", w.LPWSTR),
        ("x", w.DWORD), ("y", w.DWORD), ("width", w.DWORD), ("height", w.DWORD),
        ("columns", w.DWORD), ("rows", w.DWORD), ("fill", w.DWORD), ("flags", w.DWORD),
        ("show", w.WORD), ("reserved_bytes", w.WORD), ("reserved_data", pointer),
        ("stdin", handle), ("stdout", handle), ("stderr", handle), ("attributes", pointer),
    ]


class ProcessInfo(c.Structure):
    _fields_ = [("process", handle), ("thread", handle), ("pid", w.DWORD), ("tid", w.DWORD)]


def api(name, result, *args):
    fn = getattr(k, name)
    fn.restype = result
    fn.argtypes = args
    return fn


class Host:
    def __init__(self, dll=None):
        library = c.WinDLL(str(dll), use_last_error=True) if dll else k
        prefix = "Conpty" if dll else ""

        def bind(action, result, *args):
            fn = getattr(library, prefix + action + "PseudoConsole")
            fn.restype, fn.argtypes = result, args
            return fn

        self.create = bind("Create", w.LONG, Coord, handle, handle, w.DWORD, c.POINTER(handle))
        self.resize = bind("Resize", w.LONG, handle, Coord)
        self.close = bind("Close", None, handle)
        self.answer_da = dll is not None


SYSTEM = Host()
init_attributes = api("InitializeProcThreadAttributeList", w.BOOL, pointer, w.DWORD, w.DWORD, c.POINTER(size))
update_attributes = api("UpdateProcThreadAttribute", w.BOOL, pointer, w.DWORD, size, pointer, size, pointer, pointer)
delete_attributes = api("DeleteProcThreadAttributeList", None, pointer)
create_process = api("CreateProcessW", w.BOOL, w.LPCWSTR, w.LPWSTR, pointer, pointer, w.BOOL, w.DWORD,
                     pointer, w.LPCWSTR, c.POINTER(StartupInfo), c.POINTER(ProcessInfo))
create_job = api("CreateJobObjectW", handle, pointer, w.LPCWSTR)
assign_job = api("AssignProcessToJobObject", w.BOOL, handle, handle)
terminate_job = api("TerminateJobObject", w.BOOL, handle, w.UINT)
resume = api("ResumeThread", w.DWORD, handle)


def checked(ok):
    if not ok:
        raise c.WinError(c.get_last_error())


def check_hresult(result):
    if result < 0:
        raise OSError(f"ConPTY HRESULT {result & 0xffffffff:#010x}")


@contextmanager
def pipe():
    pair = list(win.CreatePipe(None, 0))
    try:
        yield pair
    finally:
        for end in pair:
            if end is not None:
                win.CloseHandle(end)


class Console:
    def __init__(self):
        self.console = handle()
        self._changed = threading.Condition()
        self._output = bytearray()
        self._eof = False
        self._offset = 0

    @classmethod
    @contextmanager
    def open(cls, argv, cwd, env, *, columns=100, rows=25, host=SYSTEM):
        session = cls()
        session.host = host
        with ExitStack() as stack:
            inputs = stack.enter_context(pipe())
            outputs = stack.enter_context(pipe())
            check_hresult(host.create(Coord(columns, rows), inputs[0], outputs[1], 0, c.byref(session.console)))
            stack.callback(session.close_host)
            for pair, index in ((inputs, 0), (outputs, 1)):
                win.CloseHandle(pair[index])
                pair[index] = None
            session.writer = stack.enter_context(os.fdopen(
                msvcrt.open_osfhandle(inputs.pop(), os.O_WRONLY | os.O_BINARY), "wb", buffering=0))
            reader = os.fdopen(msvcrt.open_osfhandle(outputs.pop(0), os.O_RDONLY | os.O_BINARY),
                               "rb", buffering=0)
            thread = threading.Thread(target=session._drain, args=(reader,), daemon=True)
            thread.start()
            job = create_job(None, None)
            checked(job)
            stack.callback(win.CloseHandle, job)
            session.started_at = time.perf_counter()
            session.process = session._spawn(argv, cwd, env, job)
            session.spawned_at = time.perf_counter()
            stack.callback(win.CloseHandle, session.process)
            stack.callback(terminate_job, job, 1)
            try:
                yield session
            finally:
                # Terminate any remaining processes before closing the pseudoconsole.
                # Its output must still be drained until ClosePseudoConsole returns.
                stack.close()
                thread.join(5)

    def _spawn(self, argv, cwd, env, job):
        required = size()
        init_attributes(None, 1, 0, c.byref(required))
        storage = c.create_string_buffer(required.value)
        checked(init_attributes(storage, 1, 0, c.byref(required)))
        try:
            # PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE takes the HPCON value itself.
            checked(update_attributes(storage, 0, 0x00020016, self.console,
                                      c.sizeof(self.console), None, None))
            # STARTF_USESTDHANDLES with null handles leaves console setup to
            # ConPTY even when this runner's own streams are redirected.
            info = StartupInfo(cb=c.sizeof(StartupInfo), flags=0x00000100,
                               attributes=c.cast(storage, pointer))
            child = ProcessInfo()
            line = c.create_unicode_buffer(subprocess.list2cmdline(argv))
            environment = "\0".join(f"{key}={env[key]}" for key in sorted(env, key=str.upper)) + "\0\0"
            # EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED
            flags = 0x00080000 | 0x00000400 | 0x00000004
            checked(create_process(argv[0], line, None, None, False, flags,
                                   c.cast(c.create_unicode_buffer(environment), pointer), str(cwd),
                                   c.byref(info), c.byref(child)))
            try:
                checked(assign_job(job, child.process))
                checked(resume(child.thread) != 0xffffffff)
            except BaseException:
                win.TerminateProcess(child.process, 1)
                win.CloseHandle(child.process)
                raise
            finally:
                win.CloseHandle(child.thread)
            return child.process
        finally:
            delete_attributes(storage)

    def _drain(self, reader):
        handshake = self.host.answer_da
        tail = b""
        try:
            with reader:
                while data := reader.read(4096):
                    # Standalone OpenConsole negotiates primary device attributes
                    # before attaching the child. The request can span reads.
                    if handshake:
                        chunk = tail + data
                        if b"\x1b[c" in chunk:
                            self.keys(b"\x1b[?1;2c")
                            handshake = False
                        tail = chunk[-2:]
                    with self._changed:
                        self._output.extend(data)
                        self._changed.notify_all()
        finally:
            with self._changed:
                self._eof = True
                self._changed.notify_all()

    def keys(self, data):
        for start in range(0, len(data), 1024):
            self.writer.write(data[start:start + 1024])

    def resize(self, columns, rows):
        check_hresult(self.host.resize(self.console, Coord(columns, rows)))

    def close_host(self):
        """Disconnect the pseudoconsole while its output reader is still running."""
        if self.console:
            current = self.console
            self.console = handle()
            self.host.close(current)

    def interrupt(self):
        self.keys(b"\x03")

    def expect(self, pattern, seconds=5, *, plain=False):
        end = time.monotonic() + seconds
        with self._changed:
            while True:
                chunk = bytes(self._output[self._offset:])
                spans = []
                if plain:
                    last = removed = 0
                    text = bytearray()
                    for control in re.finditer(rb"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]", chunk):
                        text.extend(chunk[last:control.start()])
                        removed += control.end() - control.start()
                        spans.append((len(text), removed))
                        last = control.end()
                    text.extend(chunk[last:])
                    chunk = bytes(text)
                match = re.search(pattern, chunk)
                if match:
                    skipped = max((n for i, n in spans if i < match.end()), default=0)
                    self._offset += match.end() + skipped
                    return match
                remaining = end - time.monotonic()
                if remaining <= 0 or self._eof:
                    raise AssertionError(f"missing terminal output matching {pattern!r}")
                self._changed.wait(remaining)

    def exit_code(self, seconds=5):
        if win.WaitForSingleObject(self.process, int(seconds * 1000)) != win.WAIT_OBJECT_0:
            raise TimeoutError("ConPTY child did not exit")
        return win.GetExitCodeProcess(self.process)

    def raw_output(self):
        with self._changed:
            return bytes(self._output)

    def discard_consumed(self):
        """Keep unread output while bounding storage in long-running tests."""
        with self._changed:
            del self._output[:self._offset]
            self._offset = 0

    def transcript(self):
        data = self.raw_output().decode("utf-8", "replace")
        # Remove terminal title updates, formatting and control characters.
        data = re.sub(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]", "", data)
        return "".join(char for char in data if char >= " " or char in "\n\r\t")
