"""Regression checks for page-edge interference in auto line segmentation."""
import unittest

import cv2
import numpy as np

from native.viethandocr_application import scanner_remove_tray


class TrayTests(unittest.TestCase):
    def setUp(self):
        self.page = np.zeros((1080, 860), np.uint8)
        for y in range(60, 800, 50):
            cv2.putText(self.page, "Handwriting", (110, y), 0, 1, 1, 2)
        self.tag = np.zeros_like(self.page)
        cv2.rectangle(self.tag, (90, 982), (151, 1019), 1, 2)
        cv2.putText(self.tag, "04", (104, 1011), 0, .65, 1, 2)

    def test_side_and_joined_edges_do_not_merge_lines(self):
        edge = np.zeros_like(self.page)
        cv2.line(edge, (90, 10), (39, 930), 1, 3)
        cv2.line(edge, (0, 206), (80, 206), 1, 3)
        for joined in (False, True):
            if joined:
                cv2.line(edge, (39, 930), (830, 1062), 1, 3)
                cv2.line(edge, (830, 1062), (830, 10), 1, 3)
            raw = (self.page | edge | self.tag).astype(bool)
            np.testing.assert_array_equal(scanner_remove_tray(raw), self.page)

    def test_keep_box_on_ordinary_page_and_text_near_footer(self):
        original = (self.page | self.tag).astype(bool)
        np.testing.assert_array_equal(scanner_remove_tray(original), original)
        edge = np.zeros_like(self.page)
        edge[10:950, 40:42] = 1
        original[955:961, 110:170] = True
        np.testing.assert_array_equal(scanner_remove_tray(original | edge.astype(bool)), original)


if __name__ == "__main__":
    unittest.main()
