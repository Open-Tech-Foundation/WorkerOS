# Files, processes, threads and common modules.
import asyncio, ctypes, decimal, fcntl, hashlib, json, mmap, multiprocessing, os, re, select, shutil, signal
import socket, sqlite3, subprocess, sys, tempfile, threading, zlib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


def square(x):
    return x * x


async def tasks():
    await asyncio.gather(*[asyncio.sleep(0.01) for _ in range(20)])
    p = await asyncio.create_subprocess_exec("cat", stdin=-1, stdout=-1)
    print(await p.communicate(b"async"))
    try:
        await asyncio.wait_for(asyncio.sleep(9), 0.02)
    except TimeoutError:
        print("timeout")


print(subprocess.run(["sh", "-c", "echo from sh; exit 3"], capture_output=True))
print(subprocess.run("echo $((6 * 7)) | cat", shell=True, text=True, capture_output=True).stdout)
total, lock = 0, threading.Lock()


def count():
    global total
    for _ in range(300):
        with lock:
            total += 1


threads = [threading.Thread(target=count) for _ in range(5)]
[t.start() for t in threads]
[t.join() for t in threads]
print(total)
with ThreadPoolExecutor(3) as pool:
    print(list(pool.map(square, range(5))))
asyncio.run(tasks())
with multiprocessing.get_context("fork").Pool(2) as pool:
    print(pool.map(square, range(5)))

with tempfile.TemporaryDirectory() as d:
    os.chdir(d)
    db = sqlite3.connect("a.db")
    print(db.execute("pragma journal_mode=wal").fetchone())
    db.execute("create table t(a)")
    db.executemany("insert into t values(?)", [(i,) for i in range(100)])
    db.commit()
    other = sqlite3.connect("a.db", timeout=0)
    print(other.execute("select sum(a) from t").fetchone())
    db.execute("begin immediate")
    try:
        other.execute("insert into t values(1)")
    except sqlite3.OperationalError as e:
        print(e)
    db.rollback(), db.close(), other.close()

    Path("m").write_bytes(b"0" * 10000)
    with open("m", "r+b") as f, mmap.mmap(f.fileno(), 0) as m:
        m[5000:5003] = b"map"
        print(os.pread(f.fileno(), 5, 4999))
        os.pwrite(f.fileno(), b"file", 6000)
        print(m[5999:6005])
        pid = os.fork()
        if pid == 0:
            m[0:5] = b"child"
            os._exit(0)
        os.waitpid(pid, 0)
        print(m[0:6])
        m.flush()
    print(hashlib.sha256(Path("m").read_bytes()).hexdigest())
    with open("m") as a, open("m") as b:
        fcntl.flock(a, fcntl.LOCK_EX)
        try:
            fcntl.flock(b, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            print("locked")
    shutil.copy("m", "n"), os.rename("n", "o")
    print(sorted(os.listdir()), Path("o").stat().st_size)
    os.chdir("/")

a, b = socket.socketpair()
a.sendall(b"ping"), a.shutdown(socket.SHUT_WR)
print(select.select([b], [], [], 1)[0] == [b], b.recv(9), b.recv(9))
signal.signal(signal.SIGALRM, lambda *_: print("alarm"))
signal.setitimer(signal.ITIMER_REAL, 0.02)
signal.pause()
print(decimal.Decimal(1) / 7, 0.1 + 0.2, 2**200, round(2.5), f"{3.14159:.3e}", ctypes.sizeof(ctypes.c_long))
print(re.sub(r"(\w+) (\w+)", r"\2 \1", "one two"), json.dumps({"a": [1.5, None, "é"]}), zlib.crc32(b"abc"))
print(sys.stdin.read().split())
sys.exit(4)
