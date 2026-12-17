import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from scan import Scanner, read_frame


class TransportTests(unittest.TestCase):
    def test_parts_are_length_framed(self):
        data = b"embedded\r\n--boundary\r\nend\0\0"
        part = b"\r\n--boundary\r\nContent-Type: image/jpeg\r\nContent-Length: %d\r\n\r\n%s" % (len(data), data)
        source = io.BytesIO(part + part)
        self.assertEqual(read_frame(source), data)
        self.assertEqual(read_frame(source), data)

    def test_invalid_parts_never_become_photos(self):
        for extra in [b"X-UStreamer-Online: false\r\n", b"Content-Length: 16\r\n",
                      b"X-Oversize: " + b"a" * 16500 + b"\r\n"]:
            with self.assertRaises(ValueError):
                read_frame(io.BytesIO(extra + b"Content-Type: image/jpeg\r\nContent-Length: 16\r\n\r\n" + b"x"*16))
        with self.assertRaises(EOFError):
            read_frame(io.BytesIO(b"Content-Type: image/jpeg\r\nContent-Length: 4096\r\n\r\nshort"))


@unittest.skipUnless(Path(__file__).with_name("rectify.so").is_file(), "build the Pi filter first")
class CameraTests(unittest.TestCase):
    def fixture(self, points, track=0):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        path = Path(folder.name) / "test.json"
        path.write_text(json.dumps(dict(source=[1280, 960], corners=points,
                                       radial=0, inset=10, quality=92, track=track)))
        scanner = Scanner(path)
        self.addCleanup(scanner.close)
        return scanner

    def render(self, scanner, points, subsampling=1, occlude=False):
        from PIL import Image, ImageDraw
        frame = Image.new("RGB", (1280, 960), "#353535")
        draw = ImageDraw.Draw(frame)
        draw.polygon([tuple(p) for p in points], fill="#ededed")
        for (x, y), colour in zip(points, ["red", "green", "blue", "black"]):
            cx = x + (32 if x < 640 else -32)
            cy = y + (36 if y < 480 else -36)
            draw.ellipse((cx-13, cy-13, cx+13, cy+13), fill=colour)
        if occlude:
            draw.rectangle((100, 170, 950, 830), fill="#573925")
        buf = io.BytesIO()
        frame.save(buf, "JPEG", quality=95, subsampling=subsampling)
        result = scanner.rectify(buf.getvalue() + b"\x00" * 120)
        return Image.open(io.BytesIO(result))

    def check_page(self, image):
        self.assertEqual(image.size, (840, 1188))
        self.assertGreater(image.crop((0, 0, 840, 8)).convert("L").getextrema()[0], 190)
        for x in (2, 838):
            self.assertGreater(image.getpixel((x, 600))[0], 180)
        for x, y, channel in [(0, 0, 0), (760, 0, 1), (760, 1108, 2)]:
            pixels = list(image.crop((x, y, x+80, y+80)).getdata())
            self.assertTrue(any(p[channel] > max(p[(channel+1)%3], p[(channel+2)%3])+65 for p in pixels))
        self.assertLess(image.crop((760, 1108, 840, 1188)).convert("L").getextrema()[0], 50)

    def test_perspective_orientation_and_jpeg_modes(self):
        corners = [[364, 69], [911, 99], [952, 923], [296, 888]]
        scanner = self.fixture(corners)
        for mode in (0, 1, 2):
            self.check_page(self.render(scanner, corners, mode))

    def test_shift_then_hand_over_sheet(self):
        ref = [[340, 60], [940, 60], [940, 900], [340, 900]]
        moved = [[x+38, y-25] for x, y in ref]
        scanner = self.fixture(ref, track=1)
        self.check_page(self.render(scanner, ref))
        for _ in range(16):
            page = self.render(scanner, moved)
        self.check_page(page)
        for _ in range(16):
            occluded = self.render(scanner, moved, occlude=True)
        # Visible top and bottom stay locked while an arm covers one edge.
        self.assertEqual(page.crop((0, 0, 840, 80)).tobytes(), occluded.crop((0, 0, 840, 80)).tobytes())
        self.assertGreater(occluded.getpixel((838, 600))[0], 180)

    def test_bad_profile_or_bad_jpeg_fails_closed(self):
        with self.assertRaises(ValueError):
            self.fixture([[10, 10], [300, 100], [10, 10], [5, 5]])
        scanner = self.fixture([[340, 60], [940, 60], [940, 900], [340, 900]])
        with self.assertRaises(ValueError):
            scanner.rectify(b"not an image" * 50)

    def test_truncated_chroma_change_does_not_poison_next_frame(self):
        from PIL import Image
        corners = [[340, 60], [940, 60], [940, 900], [340, 900]]
        scanner = self.fixture(corners)
        self.check_page(self.render(scanner, corners, 0))
        buf = io.BytesIO()
        Image.new("RGB", (1280, 960)).save(buf, "JPEG", subsampling=2)
        with self.assertRaises(ValueError):
            scanner.rectify(buf.getvalue()[:-200])
        self.check_page(self.render(scanner, corners, 0))


if __name__ == "__main__":
    unittest.main()
