#!/usr/bin/env python3
"""Check the translations of the Markdown documents against their English originals.

English is the only original. A translation sits next to its original X.md and carries the language's suffix:

    X.zh-CN.md   简体中文 (Simplified Chinese)
    X.zh-TW.md   繁體中文 (Traditional Chinese)

The suffixes are matched case-sensitively. Files under site/ (the documentation site's sources, whose
translations use the site generator's own lower-case naming) are not looked at.

The language bar lists every version of the document that exists, in the order English, 简体中文, 繁體中文.
The document's own entry is bold and not a link; the others link to the sibling files. The original starts
with the bar:

    **English** | [简体中文](X.zh-CN.md) | [繁體中文](X.zh-TW.md)

and a translation starts with a header and the bar:

    <!-- translation-of: <path of X.md from the repository root> sha256:<12 hex digits> -->
    [English](X.md) | [简体中文](X.zh-CN.md) | **繁體中文**

A document with a single translation has a bar with two entries, for example `**English** | [简体中文](X.zh-CN.md)`.
The 12 hex digits are the start of the SHA-256 of the English original, read as bytes with CRLF line endings
turned into LF, at the time the translation was last brought up to date; every translation of a document records
the hash of the English original.

Traditional Chinese texts (*.zh-TW.md) also get a wording check, which skips fenced code blocks, inline code
spans and the header comment, and reads the language label 简体中文 as the name of a language:

  - Simplified-only characters and the name written 崑崙 are errors;
  - Simplified-only words and the discarded product words 錢包 and 分行 are warnings.

`zh_tw_wording(text)` runs this check on a text and returns (line number, "error" or "warning", message) tuples.

Results:
  error    a broken structure: no original, a missing or malformed header, a header naming another
           file, a missing or wrong language bar, or a Simplified-only character in a Traditional text
           (exit status 1)
  warning  the original changed since the translation was updated (its hash differs), or a word of the
           Simplified-only list appears in a Traditional text; a translation that is behind does not fail
           the check unless --strict is given

Options:
  --fix      write the current hash of the original into each translation header that is behind
             (after updating the translation itself); structural errors are left for a person
  --strict   treat translations that are behind as errors
  --root DIR the repository root (default: found from this script's location)

Exit status: 0 no errors, 1 errors, 2 bad usage.
"""

import argparse
import hashlib
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import repofiles  # noqa: E402

# Translation suffix -> the language's own name, in the order the language bar lists them.
SUFFIXES = {".zh-CN.md": "简体中文", ".zh-TW.md": "繁體中文"}
ORIGINAL_LABEL = "English"
ZH_TW_SUFFIX = ".zh-TW.md"
# Folders whose Markdown files follow their own naming and are not checked here.
EXCLUDED_PREFIXES = ("site/",)

HEADER_RE = re.compile(r"^<!-- translation-of: (?P<path>\S+) sha256:(?P<hash>[0-9a-f]{12}) -->$")
FENCE_RE = re.compile(r"^\s*(`{3,}|~{3,})")
CODE_SPAN_RE = re.compile(r"(`+)(?:(?!\1).)+?\1")

# Characters that exist only in Simplified script: each one is a GB2312 character that no Traditional
# encoding (Big5) has, and its Traditional form is a different character. Characters that are also valid
# Traditional characters (for example 干 后 里 台 种 机 准 体) are left out on purpose.
SIMPLIFIED_ONLY = (
    "们这个来时国为对会说经过动现关开学实书报样电话务员办区却马鸟鱼门间问闻风飞车东长见贝页头买卖读写"
    "还进远选难热让认识该计论证议规则环节产觉战币钱贵贸费资贷标转换编辑译词语简终组结连续线图馆码仓库"
    "档导载盘软脑数络顾历观态应质创势励协压厅厕县喷围坚场夹奋奖妇妈宠审宽寻将尘尝层岁岛带师帐帅归当录"
    "忆忧恋恳恶悬惯懒执扩扫扬抚抢择拨挡挤挥损掷揽搁摄摆摇摊敌断旧显暂术杂权杨枪枢栏树检楼榄横欢欧殴毕"
    "汇汤没沧泽泾浅测浓涛涨润涩渐渔湾湿满滞滤灭烁烂烛烦爱爷牍牵犹独狭狮猎玛琐畅疗疮疯睁矿砖础祸秃积称"
    "稳穷窍笺笼筛签箩紧红约级纪纫纯纱纲纳纵纷纸纹纽练细绍绕绘给绝继绩绪维绵综绿缀缓缘缚缝缩罗罚罢羁习"
    "翘耸聂聋职聪肃肠肤肾肿胀脏舆舰艰茎莱莲获营萝蓝蔼虏虑蚀蚁蛮衬览订讨训讯记讲讳许讼访评诈诉诊试诗诚"
    "诞诡详误请诸诺课谁调谅谈谊谋谓谜谢谨谱负贡财责贤败账货贩贪贫贬购贯贰贱贴贺贼贾赁赂赋赌赎赏赐赔赖"
    "赚赞赠赢赵趋躯轨轩轰轴轻轿较辅辆辈辉辖辙辞辩辽迈违迟逻遗邓郑酝酱释鉴针钉钓钥钦钧钩钮钳钻铅铝铭铺"
    "链销锁锅锈锋错锚锡键锦锯镜镰闭闯闲闷闸闹阀队阴阵阶陆陈隐雏雾静韧韩顶项顺须顽顿颁颂预领颇颈频颗题"
    "额颜颠颤飘饥饭饮饰饱饲饺饼馈驱驳驴驶驻驼骂验骄骆骇骑骗骚骤鲜鸡鸣鸭鸿鹅鹰龄运达边点总设业视争医药"
    "银际济类汉龙凤华处织号删参团园块坛墙备够宝宪属户护担拟拥无晓条桥毁沟温滚滨灯灵灾炉烟猪献画盖礼窃"
    "窑笔粮纬纺统联胆脉脚艺芦苏补装询跃踪轧轮输迁递邮邻钟钢铁铃铜镇阳险随隶韦麦黄齐龟彻"
    "发单启亏变从内状仑两税阅响储监击传仅声别径决张净冲侧弃况冻举双携临尽帧义减册胁仪专丢强绑弹叠残纠桩叙"
    "溃壳筹凭浏吗沪腾拦刚届众严竞"
)
SIMPLIFIED_ONLY_SET = frozenset(SIMPLIFIED_ONLY)

# The name of Simplified Chinese is written in its own script wherever the language is named.
LANGUAGE_LABEL = "简体中文"

# The Kunlun name written with the Traditional forms the project does not use.
WRONG_NAME = "崑崙"

# Words that belong to Simplified Chinese (or to a discarded product vocabulary) and have a Traditional
# counterpart. A pattern matches the sense that differs; a word that contains a Simplified-only character
# is already reported as such and is not repeated. (word or pattern, what to write instead)
SIMPLIFIED_WORDS = [
    ("默认", "預設"), ("配置", "設定"), ("服务器", "伺服器"), ("数据库", "資料庫"), ("网关", "閘道"),
    ("连接", "連線"), ("端口", "連接埠"), ("地址", "位址"), ("证书", "憑證"), ("签名", "簽章"),
    ("密钥", "金鑰"), ("哈希", "雜湊"), ("下载", "下載"), ("发布", "發佈"),
    (r"文件(?=夾|名|路徑|系統|格式|大小)", "檔案"), ("文档", "文件"), ("仓库", "儲存庫"),
    ("日志", "日誌"), ("用户", "使用者"), ("软件", "軟體"), ("窗口", "視窗"), ("登录", "登入"),
    ("界面", "介面"), ("接口", "介面"), ("支持", "支援"), ("程序", "程式"), ("代码", "程式碼"),
    ("模板", "範本"), ("组件", "元件"), ("函数", "函式"), ("变量", "變數"), ("内存", "記憶體"),
    ("缓存", "快取"), ("队列", "佇列"), ("协议", "協定"),
    (r"(?<=[0-9一二三四五六七八九十兩幾])列(?![火車表出隊舉])", "欄位"), ("消息", "訊息"), ("信息", "資訊"),
    ("返回", "回傳、回到"), ("导出", "匯出"), ("点击", "按一下"), ("盈亏", "損益"), ("持仓", "部位"),
    ("昆仑", "昆侖"), ("錢包", "銀行"), ("分行", "銀行"),
]


def original_hash(path):
    data = path.read_bytes().replace(b"\r\n", b"\n")
    return hashlib.sha256(data).hexdigest()[:12]


def first_lines(path, count):
    text = path.read_bytes().decode("utf-8-sig")
    return [line.rstrip("\r") for line in text.split("\n")[:count]]


def split_translation(rel):
    """(suffix, repository path of the original) when rel is a translation file, else None."""
    if rel.startswith(EXCLUDED_PREFIXES):
        return None
    for suffix in SUFFIXES:
        if rel.endswith(suffix):
            return suffix, rel[: -len(suffix)] + ".md"
    return None


def language_bar(en_rel, own_suffix, existing_suffixes):
    """The language bar of a document: every existing version, own entry bold, the others linked.

    own_suffix is None for the English original.
    """
    stem = en_rel[: -len(".md")]
    en_name = Path(en_rel).name
    items = [f"**{ORIGINAL_LABEL}**" if own_suffix is None else f"[{ORIGINAL_LABEL}]({en_name})"]
    for suffix, label in SUFFIXES.items():
        if suffix not in existing_suffixes:
            continue
        name = Path(stem + suffix).name
        items.append(f"**{label}**" if suffix == own_suffix else f"[{label}]({name})")
    return " | ".join(items)


def _visible_lines(text):
    """(line number, line) of the lines outside fenced code blocks and without inline code spans."""
    fence = None
    for number, line in enumerate(text.split("\n"), 1):
        line = line.rstrip("\r")
        m = FENCE_RE.match(line)
        if fence is None:
            if m:
                fence = m.group(1)
                continue
            if HEADER_RE.match(line):
                continue
            yield number, CODE_SPAN_RE.sub(lambda s: " " * len(s.group(0)), line)
        elif m and m.group(1)[0] == fence[0] and len(m.group(1)) >= len(fence) and not line.strip()[len(m.group(1)):].strip():
            fence = None


def zh_tw_wording(text):
    """Wording problems of a Traditional Chinese text as (line number, "error" or "warning", message).

    Fenced code blocks, inline code spans and the translation header comment are skipped, so a quoted
    Simplified interface label or a command is fine inside them. Errors: Simplified-only characters and the
    name 崑崙. Warnings: the words of SIMPLIFIED_WORDS.
    """
    problems = []
    for number, line in _visible_lines(text):
        line = line.replace(LANGUAGE_LABEL, "")
        found = []
        for ch in line:
            if ch in SIMPLIFIED_ONLY_SET and ch not in found:
                found.append(ch)
        if found:
            problems.append((
                number,
                "error",
                "Simplified-only character(s) " + " ".join(f"{c} (U+{ord(c):04X})" for c in found)
                + "; write the Traditional form, or quote an interface label in backticks",
            ))
        if WRONG_NAME in line:
            problems.append((number, "error", f"write the name as 昆侖, not {WRONG_NAME}"))
        for pattern, instead in SIMPLIFIED_WORDS:
            if any(ch in SIMPLIFIED_ONLY_SET for ch in pattern):
                continue
            m = re.search(pattern, line)
            if m:
                problems.append((number, "warning", f"Simplified-Chinese word {m.group(0)}; Traditional text says {instead}"))
    return problems


def check(root, fix, strict):
    errors = 0
    behind = 0
    fixed = 0
    wording_warnings = 0
    files = repofiles.list_files(root)
    file_set = set(files)
    translations = [f for f in files if split_translation(f)]
    checked_originals = set()
    for rel in translations:
        suffix, en_rel = split_translation(rel)
        zh_path = root / rel
        en_path = root / en_rel
        problems = []
        if not en_path.is_file():
            problems.append(f"no original: {en_rel} does not exist")
        lines = first_lines(zh_path, 2) + ["", ""]
        match = HEADER_RE.match(lines[0])
        if not match:
            problems.append(
                "line 1 must be '<!-- translation-of: <original path> sha256:<12 hex digits> -->'"
            )
        elif match.group("path") != en_rel:
            problems.append(f"the header names {match.group('path')}, the original is {en_rel}")
        stem = en_rel[: -len(".md")]
        existing = {s for s in SUFFIXES if stem + s in file_set}
        expected_bar = language_bar(en_rel, suffix, existing)
        if lines[1] != expected_bar:
            problems.append(f"line 2 must be the language bar '{expected_bar}'")
        if en_path.is_file() and en_rel not in checked_originals:
            checked_originals.add(en_rel)
            expected_en_bar = language_bar(en_rel, None, existing)
            if first_lines(en_path, 1)[0] != expected_en_bar:
                problems.append(f"{en_rel} must start with the language bar '{expected_en_bar}'")
        if suffix == ZH_TW_SUFFIX:
            text = zh_path.read_bytes().decode("utf-8-sig", "replace")
            for number, level, message in zh_tw_wording(text):
                print(f"{level}: {rel}:{number}: {message}")
                repofiles.annotate(level, rel, number, message)
                if level == "error":
                    errors += 1
                else:
                    wording_warnings += 1
        if problems:
            for p in problems:
                print(f"error: {rel}: {p}")
                repofiles.annotate("error", rel, 1, p)
            errors += 1
            continue
        current = original_hash(en_path)
        recorded = match.group("hash")
        if current == recorded:
            print(f"ok: {rel}")
            continue
        if fix:
            raw = zh_path.read_bytes()
            text = raw.decode("utf-8")
            new_text = text.replace(f"sha256:{recorded} -->", f"sha256:{current} -->", 1)
            zh_path.write_bytes(new_text.encode("utf-8"))
            fixed += 1
            print(f"fixed: {rel}: sha256 {recorded} -> {current}")
            continue
        behind += 1
        message = (
            f"{en_rel} changed since this translation was updated (sha256 {current}, header "
            f"{recorded}); update the translation, then run scripts/ci/check_translations.py --fix"
        )
        level = "error" if strict else "warning"
        print(f"{level}: {rel}: {message}")
        repofiles.annotate(level, rel, 1, message)
    print(
        f"{len(translations)} translations: {errors} errors, {behind} behind"
        + (f", {wording_warnings} wording warnings" if wording_warnings else "")
        + (f", {fixed} hashes updated" if fix else "")
    )
    if errors or (strict and behind):
        return 1
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Check the *.zh-CN.md and *.zh-TW.md translations against their English originals.",
        epilog="See the module documentation at the top of this file for the header and language bar format.",
    )
    parser.add_argument("--fix", action="store_true", help="write the originals' current hashes into the headers")
    parser.add_argument("--strict", action="store_true", help="fail when a translation is behind its original")
    parser.add_argument("--root", type=Path, help="repository root (default: found from this script)")
    args = parser.parse_args(argv)
    repofiles.setup_output()
    root = args.root.resolve() if args.root else repofiles.repo_root()
    return check(root, args.fix, args.strict)


if __name__ == "__main__":
    sys.exit(main())
