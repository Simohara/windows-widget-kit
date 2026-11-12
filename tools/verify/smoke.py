"""Smoke-test a widget in temporary APPDATA without moving the real mouse.

Only the child process started here is inspected, messaged, and stopped.
Pixels stay in memory. Click coordinates are client pixels (default: centre).
"""

import argparse
import ctypes
from ctypes import wintypes as wt
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid


class BitmapHeader(ctypes.Structure):
    _fields_ = [
        ("size", wt.DWORD), ("width", wt.LONG), ("height", wt.LONG),
        ("planes", wt.WORD), ("bits", wt.WORD), ("compression", wt.DWORD),
        ("image_size", wt.DWORD), ("x_resolution", wt.LONG), ("y_resolution", wt.LONG),
        ("colours", wt.DWORD), ("important", wt.DWORD),
    ]


class Win32:
    def __init__(self):
        self.u = u = ctypes.WinDLL("user32", use_last_error=True)
        self.g = g = ctypes.WinDLL("gdi32", use_last_error=True)
        self.enum_proc = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
        u.EnumWindows.argtypes = [self.enum_proc, wt.LPARAM]
        u.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
        u.IsWindowVisible.argtypes = [wt.HWND]
        u.GetWindowRect.argtypes = u.GetClientRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
        u.SendMessageTimeoutW.argtypes = [
            wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM, wt.UINT, wt.UINT,
            ctypes.POINTER(ctypes.c_size_t),
        ]
        u.SendMessageTimeoutW.restype = wt.LPARAM
        u.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
        u.GetDC.argtypes = [wt.HWND]
        u.GetDC.restype = wt.HDC
        u.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
        g.CreateCompatibleDC.argtypes = [wt.HDC]
        g.CreateCompatibleDC.restype = wt.HDC
        g.CreateDIBSection.argtypes = [
            wt.HDC, ctypes.POINTER(BitmapHeader), wt.UINT,
            ctypes.POINTER(ctypes.c_void_p), wt.HANDLE, wt.DWORD,
        ]
        g.CreateDIBSection.restype = wt.HBITMAP
        g.SelectObject.argtypes = [wt.HDC, wt.HANDLE]
        g.SelectObject.restype = wt.HANDLE
        g.DeleteObject.argtypes = [wt.HANDLE]
        g.DeleteDC.argtypes = [wt.HDC]
        g.BitBlt.argtypes = [wt.HDC, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                            wt.HDC, ctypes.c_int, ctypes.c_int, wt.DWORD]
        g.GdiFlush.argtypes = []
        u.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))

    def owned(self, hwnd, proc):
        owner = wt.DWORD()
        self.u.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        return proc.poll() is None and owner.value == proc.pid

    def window_of(self, proc):
        found = []

        def each(hwnd, _):
            if self.owned(hwnd, proc) and self.u.IsWindowVisible(hwnd):
                found.append(hwnd)
                return False
            return True

        self.u.EnumWindows(self.enum_proc(each), 0)
        return found[0] if found else None

    def send(self, hwnd, proc, message, wparam=0, lparam=0):
        if not self.owned(hwnd, proc):
            raise RuntimeError("child window no longer belongs to the running child")
        result = ctypes.c_size_t()
        if not self.u.SendMessageTimeoutW(hwnd, message, wparam, lparam, 2, 1000, ctypes.byref(result)):
            raise RuntimeError(f"window did not respond to message {message:#x}")

    def drawn(self, hwnd, proc):
        if not self.owned(hwnd, proc):
            raise RuntimeError("child window disappeared before capture")
        rect = wt.RECT()
        if not self.u.GetWindowRect(hwnd, ctypes.byref(rect)):
            raise ctypes.WinError(ctypes.get_last_error())
        width, height = rect.right - rect.left, rect.bottom - rect.top
        if width <= 0 or height <= 0:
            return False
        screen = self.u.GetDC(None)
        memory = bitmap = previous = None
        try:
            if not screen:
                raise ctypes.WinError(ctypes.get_last_error())
            memory = self.g.CreateCompatibleDC(screen)
            if not memory:
                raise ctypes.WinError(ctypes.get_last_error())
            bits = ctypes.c_void_p()
            header = BitmapHeader(size=ctypes.sizeof(BitmapHeader), width=width, height=-height,
                                  planes=1, bits=32)
            bitmap = self.g.CreateDIBSection(screen, ctypes.byref(header), 0, ctypes.byref(bits), None, 0)
            if not bitmap or not bits.value:
                raise ctypes.WinError(ctypes.get_last_error())
            previous = self.g.SelectObject(memory, bitmap)
            if not previous or previous == ctypes.c_void_p(-1).value:
                raise ctypes.WinError(ctypes.get_last_error())
            if not self.g.BitBlt(memory, 0, 0, width, height, screen, rect.left, rect.top, 0x40CC0020):
                raise ctypes.WinError(ctypes.get_last_error())
            if not self.g.GdiFlush():
                raise ctypes.WinError(ctypes.get_last_error())
            pixels = ctypes.string_at(bits, width * height * 4)
            return any(pixels[i:i + 3] != pixels[:3] for i in range(4, len(pixels), 4))
        finally:
            if previous and previous != ctypes.c_void_p(-1).value:
                self.g.SelectObject(memory, previous)
            if bitmap:
                self.g.DeleteObject(bitmap)
            if memory:
                self.g.DeleteDC(memory)
            if screen:
                self.u.ReleaseDC(None, screen)

    def click(self, hwnd, proc, x, y):
        rect = wt.RECT()
        if not self.u.GetClientRect(hwnd, ctypes.byref(rect)):
            raise ctypes.WinError(ctypes.get_last_error())
        x = rect.right // 2 if x is None else x
        y = rect.bottom // 2 if y is None else y
        if not (0 <= x < min(rect.right, 32768) and 0 <= y < min(rect.bottom, 32768)):
            raise ValueError("click must be inside the client area and fit signed 16-bit coordinates")
        point = (y << 16) | x
        self.send(hwnd, proc, 0x0201, 1, point)  # WM_LBUTTONDOWN, MK_LBUTTON
        self.send(hwnd, proc, 0x0202, 0, point)  # WM_LBUTTONUP


def stop(proc, api, hwnd):
    try:
        if hwnd and api.owned(hwnd, proc):
            api.send(hwnd, proc, 0x0010)  # WM_CLOSE may hide a tray application.
            try:
                proc.wait(timeout=0.5)
            except subprocess.TimeoutExpired:
                pass
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=2)


def run(args):
    api = Win32()
    with tempfile.TemporaryDirectory(prefix="kit-smoke-") as appdata:
        env = os.environ.copy()
        env[args.instance_env] = uuid.uuid4().hex
        env["APPDATA"] = appdata
        proc = subprocess.Popen([str(args.exe)], cwd=args.exe.parent, env=env)
        hwnd = None
        try:
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    raise RuntimeError(f"child exited before drawing (exit {proc.returncode})")
                hwnd = api.window_of(proc)
                if hwnd and api.drawn(hwnd, proc):
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError("no visible child window with non-uniform pixels within 10 seconds")
            api.click(hwnd, proc, args.x, args.y)
            time.sleep(0.2)
            if proc.poll() is not None:
                raise RuntimeError(f"child exited after click (exit {proc.returncode})")
        finally:
            stop(proc, api, hwnd)
    print("PASS: visible window, non-uniform pixels, click, child cleanup")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--instance-env", help="instance suffix variable (default: EXE_STEM_INSTANCE)")
    parser.add_argument("--x", type=int, help="click x in client pixels")
    parser.add_argument("--y", type=int, help="click y in client pixels")
    args = parser.parse_args()
    args.exe = args.exe.resolve()
    if not args.exe.is_file():
        print(f"FAIL: executable does not exist: {args.exe}", file=sys.stderr)
        return 1
    args.instance_env = args.instance_env or args.exe.stem.upper().replace("-", "_") + "_INSTANCE"
    if "=" in args.instance_env or "\0" in args.instance_env or args.instance_env.upper() == "APPDATA":
        print("FAIL: invalid instance environment variable", file=sys.stderr)
        return 1
    if sys.platform != "win32":
        print("FAIL: this check requires Windows", file=sys.stderr)
        return 1
    try:
        return run(args)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
