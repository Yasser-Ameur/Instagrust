"""Tests of the demo content seed: run with `py -m unittest scripts/seed_demo_content_test.py` from the
repository root. They need no database, no stack and no ffmpeg."""

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("seed_demo_content", HERE / "seed_demo_content.py")
seed = importlib.util.module_from_spec(spec)
spec.loader.exec_module(seed)


class GuardTest(unittest.TestCase):
    def test_demo_and_look_names_pass(self):
        self.assertEqual(seed.check_database("sn_demo"), "sn_demo")
        self.assertEqual(seed.check_database("sn_look_demo"), "sn_look_demo")

    def test_other_names_are_refused(self):
        for name in ("snd", "sn_prod", "sn_dev_demo", "", "sn_demo; drop database x", "SN_DEMO"):
            with self.assertRaises(SystemExit):
                seed.check_database(name)


class PlanTest(unittest.TestCase):
    def test_counts_follow_the_arguments(self):
        p = seed.plan(12, 40, 6)
        self.assertEqual(len(p["names"]), 12)
        self.assertEqual(len(p["posts"]), 40)
        self.assertEqual(len(p["reels"]), 6)

    def test_plan_is_repeatable(self):
        self.assertEqual(seed.plan(12, 40, 6), seed.plan(12, 40, 6))

    def test_aspect_ratios_vary_and_some_posts_are_carousels(self):
        p = seed.plan(12, 40, 6)
        self.assertGreaterEqual(len({post["size"] for post in p["posts"]}), 4)
        self.assertTrue(any(len(post["slides"]) > 1 for post in p["posts"]))

    def test_nobody_follows_themselves(self):
        p = seed.plan(12, 40, 6)
        self.assertTrue(all(a != b for a, b in p["follows"]))

    def test_every_post_has_an_author_among_the_users(self):
        p = seed.plan(12, 40, 6)
        self.assertTrue(all(post["author"] in p["names"] for post in p["posts"]))


class ProfileTest(unittest.TestCase):
    def test_every_account_has_a_display_name_and_a_bio(self):
        for name in seed.NAMES:
            shown, bio = seed.profile_of(name)
            self.assertTrue(shown.strip() and bio.strip(), name)

    def test_an_unknown_name_falls_back_to_itself(self):
        self.assertEqual(seed.profile_of("nobody.here"), ("nobody.here", ""))


class FollowTest(unittest.TestCase):
    def test_the_viewer_follows_some_but_not_all(self):
        p = seed.plan(12, 40, 6)
        mine = {b for a, b in p["follows"] if a == p["names"][0]}
        self.assertTrue(mine)
        self.assertLess(len(mine), len(p["names"]) - 1)


class MediaTest(unittest.TestCase):
    def folder(self, entries, files=True):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        (root / "manifest.json").write_text(json.dumps(entries), encoding="utf-8")
        if files:
            for e in entries:
                (root / e["file"]).write_bytes(b"x")
        return str(root)

    def entry(self, kind, n, user):
        return {"file": f"{kind}-{n:02d}.jpg", "kind": kind, "width": 1080, "height": 1350,
                "username": user, "caption": "a caption"}

    def test_the_plan_uses_the_manifest_accounts_and_files(self):
        entries = [self.entry("post", 1, "ada.lake"), self.entry("post", 2, "jonas"),
                   self.entry("avatar", 1, "ada.lake"), self.entry("story", 1, "jonas")]
        p = seed.plan_from_media(seed.load_media(self.folder(entries)), 2)
        self.assertEqual(p["names"][0], seed.VIEWER)
        self.assertEqual(set(p["names"]), {seed.VIEWER, "ada.lake", "jonas"})
        self.assertEqual({post["file"] for post in p["posts"]}, {"post-01.jpg", "post-02.jpg"})
        self.assertEqual(len(p["stories"]), 1)
        self.assertEqual(len(p["reels"]), 2)

    def test_a_missing_picture_is_refused(self):
        with self.assertRaises(SystemExit):
            seed.load_media(self.folder([self.entry("post", 1, "ada.lake")], files=False))

    def test_a_folder_without_a_manifest_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(SystemExit):
            seed.load_media(tmp)


class ViewerTest(unittest.TestCase):
    def test_the_viewer_is_a_person_with_a_name_and_a_bio(self):
        self.assertNotEqual(seed.VIEWER, "you")
        shown, bio = seed.profile_of(seed.VIEWER)
        self.assertTrue(shown.strip() and bio.strip())
        self.assertNotEqual(shown.lower(), seed.VIEWER)

    def test_the_viewer_leads_both_plans(self):
        self.assertEqual(seed.plan(12, 40, 6)["names"][0], seed.VIEWER)


class ReelTest(unittest.TestCase):
    def media(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        entries = []
        for n, user in enumerate(["ada.lake", "jonas", "sana.k", "marco_r"], start=1):
            entries.append({"file": f"story-{n:02d}.jpg", "kind": "story", "width": 1080, "height": 1920,
                            "username": user, "caption": f"story of {user}"})
            entries.append({"file": f"post-{n:02d}.jpg", "kind": "post", "width": 1080, "height": 1350,
                            "username": user, "caption": f"post of {user}"})
            entries.append({"file": f"avatar-{n:02d}.jpg", "kind": "avatar", "width": 400, "height": 400,
                            "username": user, "caption": ""})
        entries.append({"file": "post-09.jpg", "kind": "post", "width": 1080, "height": 566,
                        "username": "jonas", "caption": "wide"})
        (root / "manifest.json").write_text(json.dumps(entries), encoding="utf-8")
        for e in entries:
            (root / e["file"]).write_bytes(b"x")
        return seed.load_media(str(root))

    def test_every_reel_is_made_from_a_real_picture_of_its_author(self):
        media = self.media()
        p = seed.plan_from_media(media, 4)
        by_file = {e["file"]: e for e in media["story"] + media["post"]}
        self.assertEqual(len(p["reels"]), 4)
        for reel in p["reels"]:
            src = by_file[reel["file"]]
            self.assertEqual(src["username"], reel["author"])
            self.assertGreater(src["height"], src["width"])
            self.assertEqual(reel["caption"], src["caption"])

    def test_no_reel_uses_a_landscape_photo(self):
        p = seed.plan_from_media(self.media(), 8)
        self.assertNotIn("post-09.jpg", {r["file"] for r in p["reels"]})

    def test_the_clips_last_6_to_12_seconds_and_vary(self):
        lengths = {seed.reel_seconds(i) for i in range(12)}
        self.assertTrue(all(6 <= n <= 12 for n in lengths))
        self.assertGreaterEqual(len(lengths), 4)

    def test_the_four_moves_differ_and_all_shake_a_little(self):
        moves = [seed.reel_motion(i, 240) for i in range(4)]
        self.assertEqual(len({m[0] for m in moves}), 3)
        self.assertEqual(len(set(moves)), 4)
        for z, x, y in moves:
            self.assertIn("sin(on/", x)
            self.assertIn("cos(on/", y)

    def test_a_pan_stays_inside_the_picture(self):
        for i in (2, 3):
            z, x, _ = seed.reel_motion(i, 241)
            self.assertEqual(z, "1.18")
            self.assertIn("(iw-iw/zoom)", x)
            self.assertIn("/240", x)


class ChatTest(unittest.TestCase):
    def test_the_partners_are_accounts_of_the_folder_and_have_scripts(self):
        self.assertEqual(len(seed.CHAT_PARTNERS), 2)
        for name in seed.CHAT_PARTNERS:
            self.assertIn(name, seed.CHAT_SCRIPTS)
            self.assertIn(name, seed.PROFILES)

    def test_every_chat_starts_with_the_viewer_and_has_natural_lines(self):
        for name, script in seed.CHAT_SCRIPTS.items():
            self.assertEqual(script[0][0], "v")
            for who, kind, text in script:
                self.assertIn(who, ("v", "p", "away"))
                if kind == "text":
                    self.assertGreater(len(text.split()), 3)

    def test_one_photo_and_one_voice_note_are_sent_by_the_viewer(self):
        kinds = [(who, kind) for script in seed.CHAT_SCRIPTS.values() for who, kind, _ in script]
        self.assertEqual(kinds.count(("v", "photo")), 1)
        self.assertEqual(kinds.count(("v", "voice")), 1)

    def test_one_chat_ends_with_a_line_the_viewer_has_not_read(self):
        script = seed.CHAT_SCRIPTS["ada.lake"]
        self.assertEqual(script[-2][0], "away")
        self.assertEqual(script[-1][0], "p")

    def test_the_photo_comes_from_someone_else(self):
        media = {"root": Path("/m"), "post": [{"file": "post-01.jpg"}],
                 "story": [{"file": "story-01.jpg", "username": "ada.lake"},
                           {"file": "story-02.jpg", "username": "jonas"}]}
        self.assertEqual(seed.chat_photo(media, "ada.lake").name, "story-02.jpg")


class FilterTest(unittest.TestCase):
    def test_every_recipe_builds_a_graph_from_local_sources_only(self):
        for recipe in seed.RECIPES:
            inputs, graph = seed.filter_for(recipe, 3, 1080, 1350)
            self.assertTrue(inputs)
            self.assertTrue(graph)
            for source in inputs:
                self.assertNotIn("://", source)


if __name__ == "__main__":
    unittest.main()
