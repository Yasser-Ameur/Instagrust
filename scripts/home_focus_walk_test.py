"""Tests of the stop check of home_focus_walk.py (py -m unittest scripts/home_focus_walk_test.py)."""

import unittest

from home_focus_walk import problem


def stop(**over):
    base = {
        "tag": "button",
        "name": "Home",
        "x": 100.0,
        "y": 20.0,
        "w": 44.0,
        "h": 44.0,
        "vw": 390,
        "vh": 844,
        "hidden": False,
        "opacity": 1.0,
        "ring": False,
    }
    return {**base, **over}


class StopCheck(unittest.TestCase):
    def test_a_painted_stop_inside_the_window_is_seen(self):
        self.assertIsNone(problem(stop()))

    def test_a_stop_off_screen_to_the_left_is_not_seen(self):
        self.assertIn("outside the window", problem(stop(x=-35.0, w=71.0)))

    def test_a_hidden_stop_is_not_seen(self):
        self.assertEqual(problem(stop(hidden=True)), "hidden")

    def test_a_stop_without_size_is_not_seen(self):
        self.assertEqual(problem(stop(w=0.0)), "no size")

    def test_a_radio_that_paints_nothing_needs_a_ring_beside_it(self):
        self.assertIn("no ring", problem(stop(tag="input[radio]", opacity=0.0)))
        self.assertIsNone(problem(stop(tag="input[radio]", opacity=0.0, ring=True)))


if __name__ == "__main__":
    unittest.main()
