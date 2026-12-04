#!/usr/bin/env python3
"""Draws the architecture diagram of the documentation site (media ID D01) in every site language and theme.

Three hosts with their services: the Gateway host holds the gateway, the Middle Office host dispatch, account,
reply, system, data and position, the Trading Platform host order and quote. Solid lines carry orders and reports, dashed lines market data and data.
The English diagram names the services by their binaries (kunlun-gateway, ...); the Chinese diagrams name them by
role, as the Apps do (行情服务 / 行情服務, ...), with the binary in small type underneath.

The output files are diagrams/architecture-<theme>-<lang>.svg under the given assets folder (the assets/ folder of
the docs branch), matching the D01 entry of site/media-catalog.toml. Only the standard library is used.

Usage: python scripts/site/make_architecture.py <assets folder>
"""
import sys
from pathlib import Path

THEMES = {
    "light": dict(bg="#f8fafc", machine="#eef2f7", machine_stroke="#cbd5e1", box="#ffffff", box_stroke="#94a3b8",
                  text="#0f172a", muted="#475569", flow="#0369a1", dashed="#64748b", accent="#0369a1"),
    "dark": dict(bg="#0f172a", machine="#111c33", machine_stroke="#334155", box="#1e293b", box_stroke="#475569",
                 text="#e2e8f0", muted="#94a3b8", flow="#38bdf8", dashed="#94a3b8", accent="#38bdf8"),
}

# Position and size of each service box: name -> (x, y, w, h).
LAYOUT = {
    "gateway": (350, 120, 230, 110),
    "dispatch": (700, 120, 240, 110),
    "account": (980, 120, 240, 110),
    "reply": (700, 300, 240, 110),
    "system": (980, 300, 240, 110),
    "position": (700, 480, 240, 110),
    "data": (980, 480, 240, 110),
    "order": (1310, 120, 250, 110),
    "quote": (1310, 480, 250, 110),
}

TEXTS = {
    "en": dict(
        font="system-ui, sans-serif",
        title="Kunlun architecture: three hosts",
        desc=("Clients reach the gateway on the Gateway host over TLS. The Middle Office host holds dispatch, account, "
              "reply, system, data and position; the Trading Platform host holds order and quote. Solid lines carry "
              "orders and reports, dashed lines carry market data and data."),
        clients="Clients",
        client_lines=("Trading terminal", "Manager App", "kunlun-cli"),
        hosts=("Gateway host", "Middle Office host", "Trading Platform host"),
        names=None,
        descs=dict(gateway="TLS entry, market data", dispatch="sessions, order uplink",
                   account="risk control, order IDs", reply="FIX 4.4 report intake",
                   system="coordination, back end", position="positions and P&amp;L", data="database access",
                   order="simulated matching", quote="5-minute bars, calendar"),
        tls="TLS", orders="orders", reports="reports", copy="copy", bars="bars",
        bars_marks="bars to mark positions", bars_gateway="bars for the gateway's clients",
        legend_solid="orders and reports", legend_dashed="market data and data",
    ),
    "zh-cn": dict(
        font="system-ui, 'Microsoft YaHei', 'PingFang SC', 'Noto Sans SC', 'Source Han Sans SC', sans-serif",
        title="昆仑架构：三台主机",
        desc=("客户端经 TLS 连到网关主机上的网关服务。中台主机运行分发、账户、回报、系统、数据与仓位服务；交易主机运行"
              "订单与行情服务。实线是委托与回报，虚线是行情与数据。"),
        clients="客户端",
        client_lines=("昆仑交易终端", "昆仑经理人", "kunlun-cli"),
        hosts=("网关主机", "中台主机", "交易主机"),
        names=dict(gateway="网关服务", dispatch="分发服务", account="账户服务", reply="回报服务",
                   system="系统服务", position="仓位服务", data="数据服务", order="订单服务", quote="行情服务"),
        descs=dict(gateway="TLS 入口、行情", dispatch="会话、委托上行", account="风控、委托编号",
                   reply="接收 FIX 4.4 回报", system="协调、经理人后端", position="持仓与盈亏",
                   data="数据库访问", order="模拟撮合", quote="5 分钟 K 线、交易日历"),
        tls="TLS", orders="委托", reports="回报", copy="副本", bars="K 线",
        bars_marks="K 线用于持仓估值", bars_gateway="供网关客户端使用的 K 线",
        legend_solid="委托与回报", legend_dashed="行情与数据",
    ),
    "zh-tw": dict(
        font="system-ui, 'Microsoft JhengHei', 'PingFang TC', 'Noto Sans TC', 'Source Han Sans TC', sans-serif",
        title="昆侖架構：三台主機",
        desc=("用戶端經 TLS 連到閘道主機上的閘道服務。中台主機執行分發、帳戶、回報、系統、資料與部位服務；交易主機執行"
              "訂單與行情服務。實線是委託與回報，虛線是行情與資料。"),
        clients="用戶端",
        client_lines=("昆侖交易終端", "昆侖經理人", "kunlun-cli"),
        hosts=("閘道主機", "中台主機", "交易主機"),
        names=dict(gateway="閘道服務", dispatch="分發服務", account="帳戶服務", reply="回報服務",
                   system="系統服務", position="部位服務", data="資料服務", order="訂單服務", quote="行情服務"),
        descs=dict(gateway="TLS 入口、行情", dispatch="工作階段、委託上行", account="風控、委託編號",
                   reply="接收 FIX 4.4 回報", system="協調、經理人後端", position="部位與損益",
                   data="資料庫存取", order="模擬撮合", quote="5 分鐘 K 線、交易日曆"),
        tls="TLS", orders="委託", reports="回報", copy="副本", bars="K 線",
        bars_marks="K 線用於部位估值", bars_gateway="供閘道用戶端使用的 K 線",
        legend_solid="委託與回報", legend_dashed="行情與資料",
    ),
}


def build(theme, lang):
    c = THEMES[theme]
    t = TEXTS[lang]
    o = []
    add = o.append
    add(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1600 900" width="1600" height="900" '
        f'font-family="{t["font"]}">')
    add(f'<title>{t["title"]}</title>')
    add(f'<desc>{t["desc"]}</desc>')
    add('<defs>')
    add(f'<marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="4" markerHeight="4" '
        f'orient="auto-start-reverse"><path d="M0 0 L10 5 L0 10 z" fill="{c["flow"]}"/></marker>')
    add(f'<marker id="arrow-dashed" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="4" markerHeight="4" '
        f'orient="auto-start-reverse"><path d="M0 0 L10 5 L0 10 z" fill="{c["dashed"]}"/></marker>')
    add('</defs>')
    add(f'<rect width="1600" height="900" fill="{c["bg"]}"/>')

    # Clients
    add(f'<rect x="40" y="90" width="250" height="170" rx="14" fill="{c["box"]}" stroke="{c["box_stroke"]}" '
        f'stroke-width="2"/>')
    add(f'<text x="165" y="132" text-anchor="middle" font-size="24" font-weight="700" '
        f'fill="{c["text"]}">{t["clients"]}</text>')
    for i, line in enumerate(t["client_lines"]):
        add(f'<text x="165" y="{168 + i * 28}" text-anchor="middle" font-size="18" fill="{c["muted"]}">{line}</text>')

    # Hosts: Gateway, Middle Office, Trading Platform
    for host, x, y, w, h in zip(t["hosts"], (330, 680, 1290), (60, 60, 60), (270, 560, 290), (230, 580, 570)):
        add(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="18" fill="{c["machine"]}" '
            f'stroke="{c["machine_stroke"]}" stroke-width="2"/>')
        add(f'<text x="{x + 20}" y="{y + 34}" font-size="20" font-weight="700" '
            f'fill="{c["accent"]}">{host}</text>')

    # Services: the English diagram shows the binary and a description; the Chinese ones show the role name,
    # the description and the binary in small type.
    for name, (x, y, w, h) in LAYOUT.items():
        cx = x + w / 2
        add(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="12" fill="{c["box"]}" '
            f'stroke="{c["box_stroke"]}" stroke-width="2"/>')
        if t["names"] is None:
            add(f'<text x="{cx}" y="{y + 46}" text-anchor="middle" font-size="22" font-weight="700" '
                f'fill="{c["text"]}">kunlun-{name}</text>')
            add(f'<text x="{cx}" y="{y + 78}" text-anchor="middle" font-size="16" '
                f'fill="{c["muted"]}">{t["descs"][name]}</text>')
        else:
            add(f'<text x="{cx}" y="{y + 38}" text-anchor="middle" font-size="22" font-weight="700" '
                f'fill="{c["text"]}">{t["names"][name]}</text>')
            add(f'<text x="{cx}" y="{y + 66}" text-anchor="middle" font-size="16" '
                f'fill="{c["muted"]}">{t["descs"][name]}</text>')
            add(f'<text x="{cx}" y="{y + 92}" text-anchor="middle" font-size="13" '
                f'font-family="ui-monospace, Consolas, monospace" fill="{c["muted"]}">kunlun-{name}</text>')

    def line(points, dashed, label=None, lx=0, ly=0):
        pts = " ".join(f"{px},{py}" for px, py in points)
        colour = c["dashed"] if dashed else c["flow"]
        style = ' stroke-dasharray="10 8"' if dashed else ""
        marker = "arrow-dashed" if dashed else "arrow"
        add(f'<polyline points="{pts}" fill="none" stroke="{colour}" stroke-width="3"{style} '
            f'marker-end="url(#{marker})"/>')
        if label:
            add(f'<text x="{lx}" y="{ly}" text-anchor="middle" font-size="15" fill="{colour}">{label}</text>')

    # Orders and reports
    line([(290, 175), (350, 175)], False, t["tls"], 320, 160)
    line([(580, 175), (700, 175)], False)
    line([(940, 175), (980, 175)], False)
    line([(1220, 175), (1310, 175)], False, t["orders"], 1265, 160)
    line([(1380, 230), (1380, 265), (880, 265), (880, 300)], False, t["reports"], 1160, 256)
    line([(760, 300), (760, 230)], False)
    line([(820, 410), (820, 480)], False, t["copy"], 845, 450)
    # Market data and data
    line([(1500, 480), (1500, 230)], True, t["bars"], 1527, 360)
    line([(940, 535), (980, 535)], True)  # position -> data
    line([(1100, 410), (1100, 480)], True)  # system -> data
    line([(1380, 590), (1380, 615), (820, 615), (820, 590)], True, t["bars_marks"], 1100, 606)
    line([(1480, 590), (1480, 740), (465, 740), (465, 230)], True, t["bars_gateway"], 1000, 732)

    # Legend
    add(f'<line x1="40" y1="830" x2="120" y2="830" stroke="{c["flow"]}" stroke-width="3" marker-end="url(#arrow)"/>')
    add(f'<text x="136" y="836" font-size="18" fill="{c["text"]}">{t["legend_solid"]}</text>')
    add(f'<line x1="400" y1="830" x2="480" y2="830" stroke="{c["dashed"]}" stroke-width="3" '
        f'stroke-dasharray="10 8" marker-end="url(#arrow-dashed)"/>')
    add(f'<text x="496" y="836" font-size="18" fill="{c["text"]}">{t["legend_dashed"]}</text>')
    add('</svg>')
    return "\n".join(o) + "\n"


def main(argv):
    if len(argv) != 1:
        print("usage: python scripts/site/make_architecture.py <assets folder>", file=sys.stderr)
        return 2
    out = Path(argv[0]) / "diagrams"
    out.mkdir(parents=True, exist_ok=True)
    for lang in TEXTS:
        for theme in THEMES:
            text = build(theme, lang)
            path = out / f"architecture-{theme}-{lang}.svg"
            path.write_text(text, encoding="utf-8", newline="\n")
            print(f"{path.as_posix()}: {len(text.encode('utf-8'))} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
