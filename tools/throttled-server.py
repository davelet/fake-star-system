"""A1.3 弱网验收用限速静态服务器（Fast 3G ≈ 1.6 Mbps ≈ 200 KB/s）。

用法：python tools/throttled-server.py <port> <dir> [rate_kB]
对 .wasm / .js 限速（HTML 不限，秒开 loading 层），模拟弱网下分阶段 loading 的进度上报。
"""

import sys
import time
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer

RATE_Bps = 200 * 1024  # Fast 3G 下行
CHUNK = 16 * 1024


class ThrottledHandler(SimpleHTTPRequestHandler):
    def copyfile(self, source, outputfile):
        path = self.path.split("?")[0]
        if path.endswith((".wasm", ".js")):
            while True:
                buf = source.read(CHUNK)
                if not buf:
                    break
                outputfile.write(buf)
                outputfile.flush()
                time.sleep(len(buf) / RATE_Bps)
        else:
            super().copyfile(source, outputfile)

    def log_message(self, fmt, *args):
        sys.stderr.write("[throttled] %s\n" % (fmt % args))


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8124
    directory = sys.argv[2] if len(sys.argv) > 2 else "dist"
    global RATE_Bps
    if len(sys.argv) > 3:
        RATE_Bps = int(sys.argv[3]) * 1024
    handler = partial(ThrottledHandler, directory=directory)
    ThreadingHTTPServer(("127.0.0.1", port), handler).serve_forever()


if __name__ == "__main__":
    main()
