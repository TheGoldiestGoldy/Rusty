import importlib.util
import io
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPTS = Path(__file__).resolve().parents[2] / ".agents/skills/rusty/drum-kit/scripts"


def load_server():
    sys.path.insert(0, str(SCRIPTS))
    try:
        spec = importlib.util.spec_from_file_location("drum_kit_serve", SCRIPTS / "serve.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module
    finally:
        sys.path.remove(str(SCRIPTS))


class DownloadHeaderTests(unittest.TestCase):
    def test_a_manifest_name_cannot_add_response_headers(self):
        serve = load_server()
        handler_class = next(
            value for value in vars(serve).values()
            if isinstance(value, type) and "send_file" in vars(value)
        )
        with tempfile.TemporaryDirectory() as folder:
            archive = Path(folder) / "kit.zip"
            archive.write_bytes(b"PK")
            handler = handler_class.__new__(handler_class)
            handler.headers = {}
            handler.command = "GET"
            handler.request_version = "HTTP/1.1"
            handler.requestline = "GET / HTTP/1.1"
            handler.client_address = ("127.0.0.1", 0)  # DevSkim: ignore DS162092
            handler.log_request = lambda *_: None
            handler.wfile = io.BytesIO()
            handler.send_file(archive, "application/zip", 'a"\r\nSet-Cookie: b=c\r\n.zip')
        head = handler.wfile.getvalue().split(b"\r\n\r\n")[0].decode()
        self.assertNotIn("\r\nSet-Cookie", head)
        self.assertIn('filename="a___Set-Cookie__b_c__.zip"', head)


if __name__ == "__main__":
    unittest.main()
