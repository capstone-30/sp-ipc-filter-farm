import csv
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import filters
import ipc_summary


class ComparisonTests(unittest.TestCase):
    def test_statistics(self):
        self.assertEqual(filters.describe([4, 1, 2, 3]), (2.5, 1.75, 3.25, 1.5))
        self.assertEqual(filters.interval([2.0]*30), (2.0, 2.0))

    def test_photo(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)/"input.ppm"
            path.write_bytes(b"P6\n# sample\n2 1\n255\n\n\0\1\2\3\4")
            self.assertEqual(filters.photo(path), (2, 1, b"\n\0\1\2\3\4"))
            path.write_bytes(b"P6\n2 1\n255\nabc")
            with self.assertRaises(ValueError):
                filters.photo(path)

    def test_malformed_input(self):
        for lang, binary in filters.BINS.items():
            for width, pixels in ((0, b""), (2049, b""), (1, b"ab"), (1, b"abcd")):
                cmd = [binary, str(width), "1", "0", "0", "1"]
                if lang == "rust":
                    cmd.append("controlled")
                result = filters.subprocess.run(cmd, input=pixels, capture_output=True)
                self.assertGreater(result.returncode, 0)
                self.assertNotIn(b"Sanitizer", result.stderr)
                self.assertNotIn(b"runtime error:", result.stderr)
                self.assertFalse(result.stdout)

    @patch.dict(os.environ, SIZES="1", PAIRS="2", PHOTO="")
    @patch("filters.environment")
    def test_order_and_rejection(self, _):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            with patch("filters.tempfile.mkdtemp", return_value=folder):
                with patch("filters.run", side_effect=[(b"abc", 1), (b"def", 1)]):
                    with self.assertRaises(ValueError):
                        filters.bench("comparison")
                self.assertFalse((root/"summary.csv").exists())
                with patch("filters.run", return_value=(b"abc", 1)):
                    filters.bench("comparison")
            with (root/"filters.csv").open() as f:
                rows = list(csv.DictReader(f))
            self.assertEqual(len(rows), 72)
            for i in range(0, len(rows), 4):
                a, b, c, d = [r["language"] for r in rows[i:i+4]]
                self.assertNotEqual(a, b)
                self.assertEqual((a, b), (d, c))

    def test_ipc_requires_complete_pairs(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root/"order.csv").write_text("1,1,c-c\n")
            d = root/"1-c-c"
            d.mkdir()
            for i in range(1, 6):
                (d/f"s{i}.csv").write_text(",".join(ipc_summary.KEY)+"\npipe,s%d,1,1,gray,1,2,1,app\n" % i)
            with self.assertRaisesRegex(ValueError, "incomplete"):
                ipc_summary.summarize(root)


if __name__ == "__main__":
    unittest.main()
