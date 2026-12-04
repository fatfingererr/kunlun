"""Tests of scripts/ci/check_translations.py on temporary repository trees."""

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_translations as ct  # noqa: E402
import repofiles  # noqa: E402

ORIGINAL = "# Title\n\nSome text.\n"
BAR_EN_2 = "**English** | [简体中文](doc.zh-CN.md)"
BAR_EN_3 = "**English** | [简体中文](doc.zh-CN.md) | [繁體中文](doc.zh-TW.md)"
BAR_EN_TW = "**English** | [繁體中文](doc.zh-TW.md)"
BAR_CN_2 = "[English](doc.md) | **简体中文**"
BAR_CN_3 = "[English](doc.md) | **简体中文** | [繁體中文](doc.zh-TW.md)"
BAR_TW_3 = "[English](doc.md) | [简体中文](doc.zh-CN.md) | **繁體中文**"
BAR_TW_2 = "[English](doc.md) | **繁體中文**"


def write(root, rel, text):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))


class TreeTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        # The temporary tree is not a git checkout: list it by walking the directory.
        patcher = mock.patch.object(repofiles, "_git_files", return_value=None)
        patcher.start()
        self.addCleanup(patcher.stop)

    def original(self, bar, body=ORIGINAL, rel="doc.md"):
        write(self.root, rel, f"{bar}\n\n{body}")

    def digest(self, rel="doc.md"):
        return ct.original_hash(self.root / rel)

    def translation(self, rel, bar, body="# 標題\n", digest=None, en_rel="doc.md"):
        digest = digest or self.digest(en_rel)
        write(self.root, rel, f"<!-- translation-of: {en_rel} sha256:{digest} -->\n{bar}\n\n{body}")

    def run_check(self, *extra):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = ct.main(["--root", str(self.root), *extra])
        return status, out.getvalue()


class LanguageBarTest(TreeTest):
    def test_two_item_bar(self):
        self.original(BAR_EN_2)
        self.translation("doc.zh-CN.md", BAR_CN_2)
        status, output = self.run_check()
        self.assertEqual(status, 0, output)
        self.assertIn("ok: doc.zh-CN.md", output)

    def test_three_item_bars(self):
        self.original(BAR_EN_3)
        self.translation("doc.zh-CN.md", BAR_CN_3)
        self.translation("doc.zh-TW.md", BAR_TW_3)
        status, output = self.run_check()
        self.assertEqual(status, 0, output)
        self.assertIn("2 translations: 0 errors, 0 behind", output)

    def test_only_a_traditional_translation(self):
        self.original(BAR_EN_TW)
        self.translation("doc.zh-TW.md", BAR_TW_2)
        status, output = self.run_check()
        self.assertEqual(status, 0, output)

    def test_original_bar_must_list_the_traditional_version(self):
        self.original(BAR_EN_2)
        self.translation("doc.zh-CN.md", BAR_CN_3)
        self.translation("doc.zh-TW.md", BAR_TW_3)
        status, output = self.run_check()
        self.assertEqual(status, 1)
        self.assertIn(f"doc.md must start with the language bar '{BAR_EN_3}'", output)

    def test_translation_bar_must_list_every_sibling(self):
        self.original(BAR_EN_3)
        self.translation("doc.zh-CN.md", BAR_CN_2)
        self.translation("doc.zh-TW.md", BAR_TW_3)
        status, output = self.run_check()
        self.assertEqual(status, 1)
        self.assertIn(f"line 2 must be the language bar '{BAR_CN_3}'", output)

    def test_own_label_must_be_bold(self):
        self.original(BAR_EN_2)
        self.translation("doc.zh-CN.md", "[English](doc.md) | [简体中文](doc.zh-CN.md)")
        status, _ = self.run_check()
        self.assertEqual(status, 1)

    def test_links_point_to_siblings_of_the_same_folder(self):
        self.original(
            "**English** | [简体中文](guide.zh-CN.md) | [繁體中文](guide.zh-TW.md)", rel="docs/guide.md"
        )
        self.translation(
            "docs/guide.zh-CN.md",
            "[English](guide.md) | **简体中文** | [繁體中文](guide.zh-TW.md)",
            en_rel="docs/guide.md",
        )
        self.translation(
            "docs/guide.zh-TW.md",
            "[English](guide.md) | [简体中文](guide.zh-CN.md) | **繁體中文**",
            en_rel="docs/guide.md",
        )
        status, output = self.run_check()
        self.assertEqual(status, 0, output)

    def test_language_bar_function(self):
        both = set(ct.SUFFIXES)
        self.assertEqual(ct.language_bar("a/b.md", None, both), "**English** | [简体中文](b.zh-CN.md) | [繁體中文](b.zh-TW.md)")
        self.assertEqual(ct.language_bar("a/b.md", ".zh-TW.md", both), "[English](b.md) | [简体中文](b.zh-CN.md) | **繁體中文**")
        self.assertEqual(ct.language_bar("a/b.md", None, {".zh-CN.md"}), "**English** | [简体中文](b.zh-CN.md)")


class HeaderTest(TreeTest):
    def test_traditional_header_records_the_english_hash(self):
        self.original(BAR_EN_3)
        self.translation("doc.zh-CN.md", BAR_CN_3)
        self.translation("doc.zh-TW.md", BAR_TW_3, digest="000000000000")
        status, output = self.run_check()
        self.assertEqual(status, 0)  # behind only warns
        self.assertIn("warning: doc.zh-TW.md", output)
        self.assertNotIn("warning: doc.zh-CN.md", output)

    def test_strict_fails_on_a_translation_that_is_behind(self):
        self.original(BAR_EN_TW)
        self.translation("doc.zh-TW.md", BAR_TW_2, digest="000000000000")
        status, output = self.run_check("--strict")
        self.assertEqual(status, 1)
        self.assertIn("error: doc.zh-TW.md", output)

    def test_fix_writes_the_hash_of_the_english_original(self):
        self.original(BAR_EN_3)
        self.translation("doc.zh-CN.md", BAR_CN_3, digest="111111111111")
        self.translation("doc.zh-TW.md", BAR_TW_3, digest="222222222222")
        status, output = self.run_check("--fix")
        self.assertEqual(status, 0, output)
        expected = self.digest()
        for rel in ("doc.zh-CN.md", "doc.zh-TW.md"):
            first = (self.root / rel).read_text(encoding="utf-8").split("\n")[0]
            self.assertEqual(first, f"<!-- translation-of: doc.md sha256:{expected} -->")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)
        self.assertIn("0 behind", output)

    def test_header_must_name_the_original(self):
        self.original(BAR_EN_TW)
        self.translation("doc.zh-TW.md", BAR_TW_2, en_rel="other.md", digest="000000000000")
        status, output = self.run_check()
        self.assertEqual(status, 1)
        self.assertIn("the header names other.md, the original is doc.md", output)

    def test_missing_header(self):
        self.original(BAR_EN_TW)
        write(self.root, "doc.zh-TW.md", f"{BAR_TW_2}\n\n# 標題\n")
        status, output = self.run_check()
        self.assertEqual(status, 1)
        self.assertIn("line 1 must be", output)

    def test_missing_original(self):
        self.translation("lonely.zh-TW.md", "[English](lonely.md) | **繁體中文**", en_rel="lonely.md", digest="000000000000")
        status, output = self.run_check()
        self.assertEqual(status, 1)
        self.assertIn("no original", output)

    def test_hash_ignores_crlf(self):
        self.original(BAR_EN_TW)
        before = self.digest()
        path = self.root / "doc.md"
        path.write_bytes(path.read_bytes().replace(b"\n", b"\r\n"))
        self.assertEqual(self.digest(), before)


class SuffixTest(TreeTest):
    def test_suffixes_are_case_sensitive(self):
        self.original("# no bar here")
        write(self.root, "doc.zh-tw.md", "not a translation header\n")
        write(self.root, "doc.zh-cn.md", "not a translation header\n")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)
        self.assertIn("0 translations", output)

    def test_site_folder_is_excluded(self):
        write(self.root, "site/content/page.zh-TW.md", "no header at all\n")
        write(self.root, "site/content/page.zh-CN.md", "no header at all\n")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)
        self.assertIn("0 translations", output)

    def test_site_folder_does_not_count_as_a_sibling(self):
        self.original(BAR_EN_2)
        self.translation("doc.zh-CN.md", BAR_CN_2)
        write(self.root, "site/doc.zh-TW.md", "ignored\n")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)


class WordingTest(TreeTest):
    def levels(self, text):
        return [(n, level) for n, level, _ in ct.zh_tw_wording(text)]

    def test_set_is_large_and_only_simplified(self):
        chars = ct.SIMPLIFIED_ONLY_SET
        self.assertGreaterEqual(len(chars), 150)
        for ch in chars:
            # Every character is a GB2312 (Simplified) character that Big5 (Traditional) does not have.
            ch.encode("gb2312")
            for codec in ("big5", "cp950"):
                with self.assertRaises(UnicodeEncodeError, msg=f"{ch} is also in {codec}"):
                    ch.encode(codec)

    def test_set_leaves_out_characters_both_scripts_use(self):
        for ch in "干后里台种机准体面表只松":
            self.assertNotIn(ch, ct.SIMPLIFIED_ONLY_SET)

    def test_traditional_text_is_clean(self):
        text = "昆侖（Kunlun）是模擬交易系統：伺服器、資料庫、閘道、部位、委託、帳戶、銀行、調撥。\n"
        self.assertEqual(ct.zh_tw_wording(text), [])

    def test_simplified_character_is_an_error(self):
        problems = ct.zh_tw_wording("第一行\n这是简体字\n")
        self.assertEqual([(n, level) for n, level, _ in problems], [(2, "error")])
        self.assertIn("这", problems[0][2])
        self.assertIn("U+8FD9", problems[0][2])

    def test_wrong_kunlun_name_is_an_error(self):
        problems = ct.zh_tw_wording("崑崙交易終端\n")
        self.assertEqual([(n, level) for n, level, _ in problems], [(1, "error")])
        self.assertIn("昆侖", problems[0][2])

    def test_correct_kunlun_name_is_clean(self):
        self.assertEqual(ct.zh_tw_wording("昆侖銀行（Bank of Kunlun）\n"), [])

    def test_simplified_kunlun_is_an_error(self):
        self.assertEqual(self.levels("昆仑\n"), [(1, "error")])

    def test_simplified_words_are_warnings(self):
        for text in ("請修改配置\n", "連接端口\n", "資料地址\n", "不支持\n", "這個程序\n", "返回頂端\n", "共三列\n", "文件夾\n"):
            self.assertEqual(self.levels(text), [(1, "warning")], text)

    def test_word_that_is_also_traditional_in_another_sense_is_not_flagged(self):
        for text in ("列出所有項目\n", "文件說明了設定\n", "一列火車\n"):
            self.assertEqual(ct.zh_tw_wording(text), [], text)

    def test_word_with_a_simplified_character_is_one_error_not_a_second_warning(self):
        self.assertEqual(self.levels("服务器\n"), [(1, "error")])

    def test_discarded_product_words_are_warnings(self):
        self.assertEqual(self.levels("基金錢包\n"), [(1, "warning")])
        self.assertEqual(self.levels("分行\n"), [(1, "warning")])

    def test_fenced_code_is_skipped(self):
        text = "正常\n\n```text\n这是简体 配置 崑崙\n```\n\n~~~\n简体\n~~~\n\n正常\n"
        self.assertEqual(ct.zh_tw_wording(text), [])

    def test_indented_fence_in_a_list_is_skipped(self):
        text = "- 項目\n\n  ```markdown\n  简体\n  ```\n"
        self.assertEqual(ct.zh_tw_wording(text), [])

    def test_text_after_a_fence_is_checked_again(self):
        text = "```\n简体\n```\n简体\n"
        self.assertEqual(self.levels(text), [(4, "error")])

    def test_inline_code_is_skipped(self):
        self.assertEqual(ct.zh_tw_wording("介面標籤 `设置` 與 ``导出`` 逐字引用\n"), [])

    def test_text_beside_inline_code_is_checked(self):
        self.assertEqual(self.levels("`设置` 这 設定\n"), [(1, "error")])

    def test_header_comment_is_skipped(self):
        text = "<!-- translation-of: 配置.md sha256:0123456789ab -->\n[English](doc.md) | **繁體中文**\n"
        self.assertEqual(ct.zh_tw_wording(text), [])

    def test_language_label_of_simplified_chinese_is_allowed(self):
        text = "[English](doc.md) | [简体中文](doc.zh-CN.md) | **繁體中文**\n\n提供 English、简体中文與繁體中文。\n"
        self.assertEqual(ct.zh_tw_wording(text), [])

    def test_line_numbers_count_every_line(self):
        text = "一\n\n```\n简\n```\n二\n简体\n"
        self.assertEqual(self.levels(text), [(7, "error")])

    def test_check_reports_wording_in_zh_tw_files_only(self):
        self.original(BAR_EN_3)
        self.translation("doc.zh-CN.md", BAR_CN_3, body="# 简体标题\n")
        self.translation("doc.zh-TW.md", BAR_TW_3, body="# 简体標題\n")
        status, output = self.run_check()
        self.assertEqual(status, 1)
        self.assertIn("error: doc.zh-TW.md:4:", output)
        self.assertNotIn("doc.zh-CN.md:", output)

    def test_check_passes_on_warnings_only(self):
        self.original(BAR_EN_TW)
        self.translation("doc.zh-TW.md", BAR_TW_2, body="# 標題\n\n請修改配置。\n")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)
        self.assertIn("warning: doc.zh-TW.md:", output)
        self.assertIn("1 wording warnings", output)


if __name__ == "__main__":
    unittest.main()
