"""A freshly booted emulator is busy for minutes, and taps get lost until it settles. This waits for that."""
import subprocess
import time


def settle():
    def times():
        return [int(n) for n in subprocess.run(["adb", "shell", "head -1 /proc/stat"], capture_output=True, text=True, check=True, timeout=60).stdout.split()[1:]]

    start, calm = time.time(), 0
    for i in range(80):
        a = times()
        time.sleep(3)
        b = times()
        free = 100 * (b[3] - a[3]) // (sum(b) - sum(a))
        calm = calm + 1 if free > 60 else 0
        if i % 10 == 0 or calm == 4:
            print(f"{time.time() - start:.0f} s: {free}% of the processor is free", flush=True)
        if calm == 4:
            return


if __name__ == "__main__":
    settle()
