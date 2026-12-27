import errno
import os
import sys

try:
    fd = os.open(sys.argv[1], os.O_RDONLY)
    os.close(fd)
    print("OPEN")
except OSError as e:
    print("errno=" + errno.errorcode.get(e.errno, str(e.errno)))
