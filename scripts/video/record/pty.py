#!/usr/bin/env python3
"""Runs a command in a terminal of a fixed size that nobody sees.

    pty.py <cols> <rows> <cell width> <cell height> <command> [args]

What comes in on stdin is typed into it, what it prints goes out on stdout. The sizes of a cell
in pixels are what a program gets when it asks how large an image may be. A line "<cols> <rows>"
on file 3 gives it another size, as when the window of a terminal is dragged.
"""
import fcntl
import os
import select
import signal
import struct
import sys
import termios

cols, rows, cell_w, cell_h = (int(v) for v in sys.argv[1:5])
command = sys.argv[5:]



def size(fd, cols, rows):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, cols * cell_w, rows * cell_h))


master, slave = os.openpty()
size(slave, cols, rows)

pid = os.fork()
if pid == 0:
    os.setsid()
    fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
    for fd in (0, 1, 2):
        os.dup2(slave, fd)
    os.close(master)
    os.close(slave)
    os.execvp(command[0], command)

os.close(slave)
watched = [0, master]
try:
    os.fstat(3)
    watched.append(3)
except OSError:
    pass
while True:
    readable, _, _ = select.select(watched, [], [])
    if master in readable:
        try:
            data = os.read(master, 65536)
        except OSError:
            data = b""
        if not data:
            break
        os.write(1, data)
    if 3 in readable:
        line = os.read(3, 64).split()
        if len(line) == 2:
            size(master, int(line[0]), int(line[1]))
            os.kill(pid, signal.SIGWINCH)
        else:
            watched.remove(3)
    if 0 in readable:
        data = os.read(0, 65536)
        if data:
            os.write(master, data)
        else:
            # Whoever typed is gone: the program is told as if the terminal were closed.
            watched.remove(0)
            os.close(master)
            break

_, status = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(status) if status else 0)
