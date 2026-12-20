import io
import unittest
from zipfile import ZipFile

import public_portable as build


def zipped(items):
    out = io.BytesIO()
    with ZipFile(out, "w") as archive:
        for name, contents in items.items():
            archive.writestr(name, contents)
    return out.getvalue()


class PublicPortableTests(unittest.TestCase):
    def test_nested_extras_with_matching_outer_files(self):
        for name in ("fixtures/memory32.png", "replay.png", "settings.json", "settings.html", "target_names_tw.json"):
            with self.subTest(name=name):
                members = dict.fromkeys(build.RUNTIME_FILES, b"")
                members[name] = b"test"
                kit = {build.RUNTIME: zipped(members)}
                package = zipped({build.NAME + "/" + build.RUNTIME: kit[build.RUNTIME]})
                with self.assertRaisesRegex(ValueError, "未批准"):
                    build.verify(package, kit)

    def test_replaced_member_under_approved_name(self):
        with self.assertRaisesRegex(ValueError, "内容未经复核"):
            build.check_runtime(zipped(dict.fromkeys(build.RUNTIME_FILES, b"replaced")))

    def test_private_outer_file(self):
        with self.assertRaisesRegex(ValueError, "便携包"):
            build.verify(zipped({build.NAME + "/statistics.json": b""}), {})

    def test_release_notes_version_match_and_mismatch(self):
        notes = "\ufeff友纪战力巡查终端 · 版本更新说明\n\nv0.2.23（2026-12-18）\n- 更新\n".encode("utf-8")
        self.assertEqual(build.check_release_notes(notes, "0.2.23"), "2026-12-18")
        with self.assertRaisesRegex(ValueError, "累计说明首个版本不匹配"):
            build.check_release_notes(notes, "0.2.24")
        with self.assertRaisesRegex(ValueError, "累计说明首个版本不匹配"):
            build.check_release_notes("无版本号说明".encode("utf-8"), "0.2.23")
