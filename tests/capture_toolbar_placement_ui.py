"""Toolbar never covers the captured area while there is room around it; inside it is compact and Tab hides it.
The side column keeps its labels and drops them only when the margin is too narrow."""
import ast, base64, io, json
from pathlib import Path
from PIL import Image, ImageDraw
from playwright.sync_api import sync_playwright, expect

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / ".qa-work" / "capture-toolbar-placement-ui"
OUT.mkdir(parents=True, exist_ok=True)
tree = ast.parse((ROOT / "tests/capture_assist.py").read_text(encoding="utf-8"))
BRIDGE = next(ast.literal_eval(n.value) for n in tree.body
              if isinstance(n, ast.Assign) and any(getattr(t, "id", None) == "BRIDGE" for t in n.targets))
for old, new in (
    ("({png, scale, theme}) =>", "({png, scale, theme, w, h, extra}) =>"),
    ("width:1280*scale,height:900*scale,scale,", "width:w*scale,height:h*scale,...extra,scale,"),
    ("if(command==='snipcast_capture_info')", """if(command==='snipcast_capture_history_list')return [];
      if(command==='snipcast_capture_copy'){window.__copies=(window.__copies||0)+1;return;}
      if(command==='snipcast_capture_info')"""),
):
    assert old in BRIDGE, old
    BRIDGE = BRIDGE.replace(old, new)


def make_page(browser, w, h, theme="dark", scale=1, **extra):
    source = Image.new("RGB", (round(w * scale), round(h * scale)), (36, 44, 60))
    draw = ImageDraw.Draw(source)
    for y in range(0, source.height, 40):
        draw.line((0, y, source.width, y), fill=(58, 70, 92))
    buf = io.BytesIO()
    source.save(buf, format="PNG")
    page = browser.new_page(viewport={"width": w, "height": h}, device_scale_factor=scale)
    errors = []
    page.on("pageerror", lambda err: errors.append(str(err)))
    page.set_default_timeout(5000)
    cfg = dict(png=base64.b64encode(buf.getvalue()).decode(), scale=scale, theme=theme, w=w, h=h, extra=extra)
    page.add_init_script(f"({BRIDGE})({json.dumps(cfg)})")
    page.goto("http://127.0.0.1:1420/?snipcast=capture")
    page.wait_for_function("document.querySelector('.capture--presented')")
    return page, errors


def drag(page, a, b):
    page.mouse.move(*a)
    page.mouse.down()
    page.mouse.move(*b, steps=6)
    page.mouse.up()
    page.locator(".capture__toolbar").wait_for()
    page.wait_for_timeout(60)


def box(page, selector):
    r = page.locator(selector).bounding_box()
    return r["x"], r["y"], r["x"] + r["width"], r["y"] + r["height"]


def overlap(a, b):
    return max(0, min(a[2], b[2]) - max(a[0], b[0])) * max(0, min(a[3], b[3]) - max(a[1], b[1]))


def inside(r, bounds):
    return r[0] >= bounds[0] + 7.5 and r[1] >= bounds[1] + 7.5 and r[2] <= bounds[2] - 7.5 and r[3] <= bounds[3] - 7.5


def layout(page):
    return page.locator(".capture__toolbar").get_attribute("data-layout")


def labels(page):
    """How many buttons show a readable label and whether any of them is clipped."""
    spans = page.locator(".capture__toolbar .capture__btn > span").evaluate_all(
        "els=>els.map(e=>({shown:e.offsetWidth>2&&getComputedStyle(e).clipPath==='none',clipped:e.scrollWidth>e.offsetWidth+1}))")
    shown = [s for s in spans if s["shown"]]
    assert not any(s["clipped"] for s in shown), spans
    assert len(shown) in (0, len(spans)), spans
    return len(shown)


# viewport, selection start -> end (release point), expected layout, expected side
CASES = [
    ("reported", (1920, 1080), (567, 97), (1008, 1066), "row", "above"),
    ("reported-reversed", (1920, 1080), (1008, 1066), (567, 97), "row", "above"),
    ("tall", (1920, 1080), (567, 60), (1008, 1066), "column", "right"),
    ("tall-reversed", (1920, 1080), (1008, 1066), (567, 60), "column", "left"),
    ("tall-near-right-edge", (1920, 1080), (1300, 40), (1880, 1050), "column", "left"),
    ("tall-near-left-edge", (1920, 1080), (1200, 1050), (60, 40), "column", "right"),
    ("small-center", (1920, 1080), (800, 400), (1100, 600), "row", "below"),
    ("low", (1920, 1080), (600, 700), (1300, 1040), "row", "above"),
    ("wide-short", (1920, 1080), (20, 40), (1900, 400), "row", "below"),
    ("bar-below-only", (1920, 1080), (567, 300), (1008, 970), "row", "below"),
    ("bar-above-only", (1920, 1080), (567, 110), (1008, 1066), "row", "above"),
    ("low-near-left", (1920, 1080), (10, 300), (400, 970), "row", "below"),
    ("laptop-shifted-bar", (1280, 720), (400, 120), (820, 610), "row", "below"),
    ("small-laptop", (1093, 614), (280, 20), (620, 600), "column", "right"),
]

results = []
with sync_playwright() as p:
    browser = p.chromium.launch(headless=True)
    for name, (w, h), a, b, want, side in CASES:
        for theme, scale in (("dark", 1), ("light", 1.5)):
            page, errors = make_page(browser, w, h, theme, scale)
            drag(page, a, b)
            sel = (min(a[0], b[0]), min(a[1], b[1]), max(a[0], b[0]), max(a[1], b[1]))
            screen = (0, 0, w, h)
            before = box(page, ".capture__toolbar")
            where = (name, theme, before, sel)
            assert layout(page) == want, (where, layout(page))
            assert inside(before, screen), where
            assert labels(page) == 12, (where, labels(page))
            assert overlap(before, sel) == 0, where
            assert {"right": before[0] >= sel[2] + 4, "left": before[2] <= sel[0] - 4,
                    "below": before[1] >= sel[3] + 4, "above": before[3] <= sel[1] - 4}[side], (side, where)
            for tool in ("arrow", "line", "rect", "freehand", "text"):
                page.locator(f"[data-tool-anchor={tool}]").click()
                page.wait_for_timeout(50)
                # Choosing a tool never moves the toolbar under the cursor.
                assert box(page, ".capture__toolbar") == before, (tool, where, box(page, ".capture__toolbar"))
                opts = box(page, ".capture__opts")
                assert inside(opts, screen), (tool, where, opts)
                assert overlap(opts, sel) == 0 and overlap(opts, before) == 0, (tool, where, opts)
                if name in ("reported", "bar-below-only", "laptop-shifted-bar"):
                    # No room above/below the bar: options stand beside it, level with its outer edge.
                    assert opts[2] <= before[0] - 7 or opts[0] >= before[2] + 7, (tool, where, opts)
                    edge = 3 if side == "below" else 1
                    assert abs(opts[edge] - before[edge]) < 1, (tool, where, opts)
                if tool == "rect":
                    page.screenshot(path=str(OUT / f"{name}-{theme}.png"))
            # The accessible name does not depend on the layout.
            expect(page.get_by_role("button", name="Копировать")).to_have_count(1)
            page.get_by_title("Сохранить как файл", exact=True).hover()
            page.locator(".capture__quick").wait_for()
            quick = box(page, ".capture__quick")
            assert inside(quick, screen) and overlap(quick, before) == 0, (where, quick)
            if want == "column":
                assert overlap(quick, sel) == 0, (where, quick)
                page.screenshot(path=str(OUT / f"{name}-{theme}-quick.png"))
            assert not errors, errors
            page.close()
            results.append(dict(case=name, theme=theme, layout=want, side=side))

    # Margins fit the toolbar only: it stays outside, options cover the area as little as possible.
    for a, b, want in (((200, 120), (1720, 930), "row"), ((160, 60), (1760, 1020), "column-icons"),
                       ((230, 60), (1690, 1020), "column")):
        page, errors = make_page(browser, 1920, 1080)
        drag(page, a, b)
        bar = box(page, ".capture__toolbar"); sel = (*a, *b)
        assert layout(page) == want and overlap(bar, sel) == 0, (layout(page), bar)
        assert labels(page) == (0 if want == "column-icons" else 12)
        page.locator("[data-tool-anchor=rect]").click(); page.wait_for_timeout(50)
        opts = box(page, ".capture__opts")
        assert box(page, ".capture__toolbar") == bar and overlap(opts, bar) == 0 and inside(opts, (0, 0, 1920, 1080)), opts
        assert overlap(opts, sel) < .6 * (opts[2] - opts[0]) * (opts[3] - opts[1]), (want, opts)
        page.screenshot(path=str(OUT / f"tight-{want}.png"))
        assert not errors, errors
        page.close()
        results.append(dict(case="tight", layout=want))

    # A small screen a few pixels short for the options: the labelled toolbar still stays outside.
    page, errors = make_page(browser, 1093, 614)
    drag(page, (300, 20), (640, 600))
    assert layout(page) == "column" and labels(page) == 12
    assert overlap(box(page, ".capture__toolbar"), (300, 20, 640, 600)) == 0
    page.locator("[data-tool-anchor=rect]").click(); page.wait_for_timeout(50)
    opts = box(page, ".capture__opts")
    assert inside(opts, (0, 0, 1093, 614)) and overlap(opts, box(page, ".capture__toolbar")) == 0, opts
    page.screenshot(path=str(OUT / "tight-laptop.png"))
    assert not errors, errors
    page.close()

    # Adding a drawing shows "Очистить": the column grows and still stays outside.
    page, errors = make_page(browser, 1920, 1080)
    drag(page, (567, 60), (1008, 1066))
    page.locator("[data-tool-anchor=rect]").click()
    drag(page, (620, 200), (800, 400))
    expect(page.get_by_role("button", name="Очистить")).to_be_visible()
    assert overlap(box(page, ".capture__toolbar"), (567, 60, 1008, 1066)) == 0
    # A dragged column keeps its shape; Home returns the automatic place.
    auto = box(page, ".capture__toolbar")
    grip = page.locator("[data-toolbar-grip]")
    g = box(page, "[data-toolbar-grip]")
    page.mouse.move((g[0] + g[2]) / 2, (g[1] + g[3]) / 2)
    page.mouse.down(); page.mouse.move(1500, 300, steps=6); page.mouse.up()
    page.wait_for_timeout(50)
    moved = box(page, ".capture__toolbar")
    assert layout(page) == "column" and moved[0] > auto[0] + 100, (auto, moved)
    assert abs((moved[2] - moved[0]) - (auto[2] - auto[0])) < 1
    assert overlap(box(page, ".capture__opts"), moved) == 0
    grip.focus(); page.keyboard.press("Home"); page.wait_for_timeout(50)
    assert box(page, ".capture__toolbar") == auto
    assert not errors, errors
    page.close()

    # Full screen: no room anywhere -> compact row inside; Tab frees the picture.
    for theme, scale, (w, h) in (("dark", 1, (1920, 1080)), ("light", 1.5, (1280, 720))):
        page, errors = make_page(browser, w, h, theme, scale)
        page.mouse.move(w / 2, h / 3)
        page.keyboard.press("a")
        bar, opts, hints = (page.locator(s) for s in (".capture__toolbar", ".capture__opts", ".capture__shortcuts"))
        bar.wait_for(); page.wait_for_timeout(60)
        inner = box(page, ".capture__toolbar")
        assert layout(page) == "compact" and inside(inner, (0, 0, w, h)) and inner[1] > h * .8, inner
        assert inner[3] - inner[1] < 70, inner
        page.locator("[data-tool-anchor=rect]").click(); page.wait_for_timeout(50)
        assert box(page, ".capture__toolbar") == inner
        assert box(page, ".capture__opts")[3] <= inner[1] - 7
        page.screenshot(path=str(OUT / f"fullscreen-{theme}.png"))
        expect(hints).to_contain_text("скрыть панель")
        # Tab works right after a mouse click on a button and after using a slider.
        page.keyboard.press("Tab")
        expect(bar).to_be_hidden(); expect(opts).to_be_hidden(); expect(hints).to_contain_text("показать панель")
        page.screenshot(path=str(OUT / f"fullscreen-{theme}-hidden.png"))
        # The picture under the panel accepts drawing, hotkeys keep working.
        drag_y = (inner[1] + inner[3]) / 2
        page.mouse.move(inner[0] + 20, drag_y); page.mouse.down()
        page.mouse.move(inner[0] + 160, drag_y - 60, steps=5); page.mouse.up()
        expect(page.locator(".capture__kp")).to_have_count(2)
        expect(bar).to_be_hidden()
        page.keyboard.press("1"); expect(bar).to_be_hidden()
        page.keyboard.press("c"); page.wait_for_function("window.__copies===1")
        page.keyboard.press("Tab"); expect(bar).to_be_visible(); expect(opts).to_be_visible()
        page.get_by_role("slider", name="Толщина линии").click()
        page.keyboard.press("Tab"); expect(bar).to_be_hidden()
        page.keyboard.press("Tab"); expect(bar).to_be_visible()
        # Keyboard users still walk through the toolbar with Tab.
        page.evaluate("document.activeElement.blur()")
        page.keyboard.press("Shift+Tab"); page.keyboard.press("Shift+Tab"); page.keyboard.press("Tab")
        expect(bar).to_be_visible()
        assert page.evaluate("document.activeElement.closest('.capture__ui')!==null")
        # Hiding is not remembered for the next full-screen selection.
        page.evaluate("document.activeElement.blur()")
        page.keyboard.press("Tab"); expect(bar).to_be_hidden()
        page.mouse.move(w / 2, h / 3); page.keyboard.press("a"); expect(bar).to_be_visible()
        assert not errors, errors
        page.close()
        results.append(dict(case="fullscreen", theme=theme, compact=True, tab=True))

    # Two monitors: the toolbar stays on the monitor where the mouse was released.
    monitors = [dict(x=-1600 + i * 1280, y=-200, width=1280, height=900, scale=1) for i in range(2)]
    for a, b, want, screen in (
        ((900, 10), (1270, 890), "column", (0, 0, 1280, 900)),
        ((1290, 10), (1700, 890), "column", (1280, 0, 2560, 900)),
        ((1285, 5), (2555, 895), "compact", (1280, 0, 2560, 900)),
        ((1100, 300), (1500, 500), "row", (1280, 0, 2560, 900)),
    ):
        page, errors = make_page(browser, 2560, 900, monitors=monitors)
        drag(page, a, b)
        bar = box(page, ".capture__toolbar")
        assert layout(page) == want and inside(bar, screen), (a, b, layout(page), bar)
        if want != "compact":
            assert overlap(bar, (*a, *b)) == 0, (a, b, bar)
        page.locator("[data-tool-anchor=rect]").click(); page.wait_for_timeout(50)
        assert box(page, ".capture__toolbar") == bar and inside(box(page, ".capture__opts"), screen)
        assert not errors, errors
        page.close()
    results.append(dict(case="two monitors", passed=True))

    # Video selection uses the same placement and keeps its readable controls.
    for theme in ("dark", "light"):
        page, errors = make_page(browser, 1920, 1080, theme, videoSelection=True)
        drag(page, (567, 60), (1008, 1066))
        assert layout(page) == "column" and overlap(box(page, ".capture__toolbar"), (567, 60, 1008, 1066)) == 0
        page.screenshot(path=str(OUT / f"video-{theme}.png"))
        assert not errors, errors
        page.close()
    browser.close()
(OUT / "results.json").write_text(json.dumps(results, indent=2, ensure_ascii=False), encoding="utf-8")
print(json.dumps(results, ensure_ascii=False))
