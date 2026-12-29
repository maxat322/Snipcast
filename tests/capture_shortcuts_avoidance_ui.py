"""Verify CaptureShortcuts avoids cursor, selection (incl. resize handles), and floating panels."""
import ast
import base64
import io
import json
from pathlib import Path
from PIL import Image
from playwright.sync_api import sync_playwright, expect

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / ".qa-work" / "capture-shortcuts-avoidance"
OUT.mkdir(parents=True, exist_ok=True)

tree = ast.parse((ROOT / "tests/capture_assist.py").read_text(encoding="utf-8"))
BRIDGE = next(
    ast.literal_eval(n.value)
    for n in tree.body
    if isinstance(n, ast.Assign) and any(getattr(t, "id", None) == "BRIDGE" for t in n.targets)
)
BRIDGE = BRIDGE.replace(
    "window.qa={session:1",
    "window.qa={session:1,monitors:undefined,quickLocations:[{name:'Рабочий стол',path:'C:/qa'}]",
)
BRIDGE = BRIDGE.replace(
    "if(command==='snipcast_get_config')return {theme,screenshotQuickLocations:[],screenshotFormat:'png'};",
    "if(command==='snipcast_get_config')return {theme,screenshotQuickLocations:qa.quickLocations,screenshotFormat:'png'};",
)
BRIDGE = BRIDGE.replace(
    "if(command==='snipcast_capture_info')return {label:'capture-0',imageName:`frame-${qa.session}.png`,x:-1600,y:-200,width:1280*scale,height:900*scale,scale,candidates:qa.candidates,",
    "if(command==='snipcast_capture_history_list')return [];"
    "if(command==='snipcast_capture_move_cursor')return {x:0,y:0};"
    "if(command==='snipcast_capture_info')return {label:'capture-0',imageName:`frame-${qa.session}.png`,x:-1600,y:-200,width:1280*scale,height:900*scale,scale,candidates:qa.candidates,...(qa.monitors?{monitors:qa.monitors}:{}),",
)


def make_page(browser, theme="dark", scale=1, viewport=None, monitors=None, quick_locations=None):
    vp = viewport or {"width": 1280, "height": 900}
    source = Image.new("RGB", (round(1280 * scale), round(900 * scale)), (24, 28, 38))
    buf = io.BytesIO()
    source.save(buf, format="PNG")
    page = browser.new_page(viewport=vp, device_scale_factor=scale)
    errors = []
    page.on("pageerror", lambda err: errors.append(str(err)))
    page.set_default_timeout(5000)
    page.add_init_script(
        f"({BRIDGE})({json.dumps(dict(png=base64.b64encode(buf.getvalue()).decode(), scale=scale, theme=theme))})"
    )
    if monitors is not None:
        page.add_init_script(f"qa.monitors={json.dumps(monitors)};")
    if quick_locations is not None:
        page.add_init_script(f"qa.quickLocations={json.dumps(quick_locations)};")
    page.goto("http://127.0.0.1:1420/?snipcast=capture")
    page.wait_for_function("document.querySelector('.capture--presented')")
    return page, errors


def drag_mouse(page, start, end, steps=8):
    page.mouse.move(start[0], start[1])
    page.mouse.down()
    page.mouse.move(end[0], end[1], steps=steps)
    page.mouse.up()


def expand_box(box, pad):
    return {
        "x": box["x"] - pad,
        "y": box["y"] - pad,
        "width": box["width"] + pad * 2,
        "height": box["height"] + pad * 2,
    }


def overlap_area(a, b):
    x = min(a["x"] + a["width"], b["x"] + b["width"]) - max(a["x"], b["x"])
    y = min(a["y"] + a["height"], b["y"] + b["height"]) - max(a["y"], b["y"])
    return x * y if x > 0 and y > 0 else 0


def assert_no_overlap(a, b, label):
    area = overlap_area(a, b)
    assert area == 0, f"{label}: unexpected overlap {area:.1f}px^2 between {a} and {b}"


def assert_inside_bounds(box, bounds, label):
    assert box["x"] >= bounds["x"] - 0.5, (label, box, bounds)
    assert box["y"] >= bounds["y"] - 0.5, (label, box, bounds)
    assert box["x"] + box["width"] <= bounds["x"] + bounds["width"] + 0.5, (label, box, bounds)
    assert box["y"] + box["height"] <= bounds["y"] + bounds["height"] + 0.5, (label, box, bounds)


def run_pure_logic_tests(browser):
    page, errors = make_page(browser)
    res = page.evaluate(
        """async () => {
          const { chooseHintCorner } = await import('/src/capture/CaptureShortcuts.tsx');
          const size = { w: 300, h: 180 };
          const positions = [
            { x: 16, y: 704 },   // 0: BL
            { x: 16, y: 16 },    // 1: TL
            { x: 964, y: 16 },   // 2: TR
            { x: 964, y: 704 },  // 3: BR
          ];
          const cases = {};
          // 1. Returns 0 when home is clear
          cases.homeClear = chooseHintCorner({ positions, size, current: 2, cursor: { x: 640, y: 450 }, selection: null, panels: [] });
          // 2. Moves away from 0 when selection overlaps 0 even with cursor null or far away
          cases.selNullCursor = chooseHintCorner({ positions, size, current: 0, cursor: null, selection: { x: 10, y: 690, w: 260, h: 200 }, panels: [] });
          cases.selFarCursor = chooseHintCorner({ positions, size, current: 0, cursor: { x: 1200, y: 100 }, selection: { x: 10, y: 690, w: 260, h: 200 }, panels: [] });
          // 3. Moves away from 0 when a panel overlaps 0
          cases.panelBlocksHome = chooseHintCorner({ positions, size, current: 0, cursor: { x: 640, y: 100 }, selection: null, panels: [{ x: 40, y: 720, w: 200, h: 60 }] });
          // 4. All 4 corners overlap selection -> prefers corner without panel/cursor overlap (tier 1 over tier 2/3/5)
          const full = { x: 0, y: 0, w: 1280, h: 900 };
          cases.fullPreferClear = chooseHintCorner({
            positions,
            size,
            current: 0,
            cursor: { x: 50, y: 750 }, // blocks BL (tier 5)
            selection: full,
            panels: [
              { x: 20, y: 20, w: 200, h: 80 },  // blocks TL (tier 3)
              { x: 980, y: 720, w: 200, h: 80 }, // blocks BR (tier 3)
            ],
          }); // only TR (2) is tier 1
          cases.fullDodgeCursor = chooseHintCorner({
            positions,
            size,
            current: 2,
            cursor: { x: 1000, y: 50 }, // blocks TR (tier 5)
            selection: full,
            panels: [
              { x: 20, y: 20, w: 200, h: 80 }, // blocks TL (tier 3)
              { x: 980, y: 720, w: 200, h: 80 }, // blocks BR (tier 3)
            ],
          }); // BL (0) is tier 1
          // 5. Stay-put stability: when current is 2 (tier 0) and 0 is blocked by selection, moving cursor elsewhere keeps 2
          const selBL = { x: 10, y: 690, w: 260, h: 200 };
          cases.stayPutA = chooseHintCorner({ positions, size, current: 2, cursor: { x: 100, y: 100 }, selection: selBL, panels: [] });
          cases.stayPutB = chooseHintCorner({ positions, size, current: 2, cursor: { x: 900, y: 800 }, selection: selBL, panels: [] });
          // 6. Cursor return hysteresis: 14px outside home (>12 and <=16) stays at 2; 18px outside returns to 0
          cases.hystStay = chooseHintCorner({ positions, size, current: 2, cursor: { x: 16 + 300 + 14, y: 750 }, selection: null, panels: [] });
          cases.hystReturn = chooseHintCorner({ positions, size, current: 2, cursor: { x: 16 + 300 + 18, y: 750 }, selection: null, panels: [] });
          // 7. Narrow 680x900 seam: cursor in the 10px gap between TL and TR stays off toolbar; cursor inside TL dodges to TR
          const narrowPositions = [
            { x: 16, y: 574 },
            { x: 16, y: 16 },
            { x: 345, y: 16 },
            { x: 345, y: 574 },
          ];
          const narrowSize = { w: 319, h: 310 };
          const narrowSel = { x: 0, y: 0, w: 680, h: 900 };
          const narrowPanels = [{ x: 8, y: 738, w: 664, h: 154 }];
          cases.narrowSeam = chooseHintCorner({ positions: narrowPositions, size: narrowSize, current: 0, cursor: { x: 340, y: 200 }, selection: narrowSel, panels: narrowPanels });
          cases.narrowInsideTL = chooseHintCorner({ positions: narrowPositions, size: narrowSize, current: 1, cursor: { x: 175, y: 170 }, selection: narrowSel, panels: narrowPanels });
          return cases;
        }"""
    )
    assert res["homeClear"] == 0, res
    assert res["selNullCursor"] != 0, res
    assert res["selFarCursor"] != 0, res
    assert res["panelBlocksHome"] != 0, res
    assert res["fullPreferClear"] == 2, res
    assert res["fullDodgeCursor"] == 0, res
    assert res["stayPutA"] == 2 and res["stayPutB"] == 2, res
    assert res["hystStay"] == 2, res
    assert res["hystReturn"] == 0, res
    assert res["narrowSeam"] in (1, 2), res
    assert res["narrowInsideTL"] == 2, res
    assert not errors, errors
    page.close()
    return res


results = []
with sync_playwright() as p:
    browser = p.chromium.launch(headless=True)
    pure = run_pure_logic_tests(browser)
    results.append({"pureLogic": pure})

    for theme in ("dark", "light"):
        for scale in (1, 1.5):
            page, errors = make_page(browser, theme=theme, scale=scale)
            hints = page.locator(".capture__shortcuts")
            tb = page.locator(".capture__toolbar")
            frame = page.locator(".capture__frame")
            grip = page.locator("[data-toolbar-grip]")

            # 1. Exact screenshot repro: small bottom-left selection where toolbar sits above it
            drag_mouse(page, (10, 690), (270, 890), steps=6)
            page.mouse.move(900, 300)
            page.wait_for_timeout(60)
            hb = hints.bounding_box()
            fb = frame.bounding_box()
            tbb = tb.bounding_box()
            assert hints.get_attribute("data-corner") != "0", hb
            assert_no_overlap(hb, expand_box(fb, 4), f"{theme}@{scale} repro frame+handles")
            assert_no_overlap(hb, tbb, f"{theme}@{scale} repro toolbar")
            if scale == 1:
                page.screenshot(path=str(OUT / f"repro-bottom-left-{theme}.png"))

            # Zero unnecessary jumping while moving across selection and toolbar
            corner_hold = hints.get_attribute("data-corner")
            for pt in [(120, 790), (tbb["x"] + tbb["width"] / 2, tbb["y"] + tbb["height"] / 2), (200, 720)]:
                page.mouse.move(*pt)
                page.wait_for_timeout(30)
                assert hints.get_attribute("data-corner") == corner_hold, (pt, corner_hold, hints.get_attribute("data-corner"))

            # Actively dragging the NE resize handle of that bottom-left selection (data-mode="drag")
            ne = page.locator("[data-handle='ne']").bounding_box()
            page.mouse.move(ne["x"] + ne["width"] / 2, ne["y"] + ne["height"] / 2)
            page.mouse.down()
            page.mouse.move(310, 650, steps=6)
            page.wait_for_timeout(40)
            expect(hints).to_have_attribute("data-mode", "drag")
            hb_drag = hints.bounding_box()
            fb_drag = frame.bounding_box()
            assert_no_overlap(hb_drag, expand_box(fb_drag, 4), f"{theme}@{scale} resize-drag frame+handles")
            if scale == 1:
                page.screenshot(path=str(OUT / f"repro-resize-drag-{theme}.png"))
            page.mouse.up()
            page.wait_for_timeout(40)

            # 2. Reverse action: draw a new selection in top-right -> hints returns to corner 0
            page.mouse.move(700, 80)
            page.mouse.down()
            page.mouse.move(1150, 350, steps=6)
            page.mouse.up()
            page.mouse.move(900, 200)
            page.wait_for_timeout(60)
            expect(hints).to_have_attribute("data-corner", "0")

            # 3. Toolbar drag & keyboard nudge into bottom-left corner
            drag_mouse(page, (350, 120), (900, 360), steps=6)
            page.mouse.move(600, 200)
            page.wait_for_timeout(60)
            expect(hints).to_have_attribute("data-corner", "0")
            home_box = hints.bounding_box()

            gb = grip.bounding_box()
            page.mouse.move(gb["x"] + gb["width"] / 2, gb["y"] + gb["height"] / 2)
            page.mouse.down()
            page.mouse.move(28, 780, steps=8)
            page.mouse.up()
            page.mouse.move(600, 200)
            page.wait_for_timeout(60)
            assert hints.get_attribute("data-corner") != "0"
            assert_no_overlap(hints.bounding_box(), tb.bounding_box(), f"{theme}@{scale} dragged toolbar")
            if scale == 1:
                page.screenshot(path=str(OUT / f"toolbar-dragged-bl-{theme}.png"))

            # Double-click grip resets toolbar -> once cursor leaves home, hints returns home
            gb = grip.bounding_box()
            page.mouse.dblclick(gb["x"] + gb["width"] / 2, gb["y"] + gb["height"] / 2)
            page.mouse.move(600, 200)
            page.wait_for_timeout(60)
            expect(hints).to_have_attribute("data-corner", "0")

            # Keyboard nudge into corner 0, then Home returns
            grip.focus()
            for _ in range(10):
                page.keyboard.press("Shift+ArrowDown")
                page.keyboard.press("Shift+ArrowLeft")
            page.wait_for_timeout(60)
            assert hints.get_attribute("data-corner") != "0"
            assert_no_overlap(hints.bounding_box(), tb.bounding_box(), f"{theme}@{scale} nudged toolbar")
            page.keyboard.press("Home")
            page.wait_for_timeout(60)
            expect(hints).to_have_attribute("data-corner", "0")

            # 4. Tool options (.capture__opts) overlapping corner 0 without toolbar overlapping corner 0
            drag_mouse(page, (100, 120), (700, 440), steps=6)
            page.mouse.move(950, 120)
            page.wait_for_timeout(60)
            expect(hints).to_have_attribute("data-corner", "0")
            home_box = hints.bounding_box()
            page.locator("[data-tool-anchor='text']").click()
            page.get_by_role("checkbox", name="Обводка текста", exact=True).check()
            page.mouse.move(950, 120)
            page.wait_for_timeout(60)
            opts = page.locator(".capture__opts")
            expect(opts).to_be_visible()
            ob = opts.bounding_box()
            tbb = tb.bounding_box()
            hb = hints.bounding_box()
            assert_no_overlap(hb, ob, f"{theme}@{scale} opts")
            assert_no_overlap(hb, tbb, f"{theme}@{scale} opts toolbar")
            # Confirm this scenario really exercised opts blocking home corner (toolbar stayed above home)
            assert overlap_area(ob, home_box) > 0, (ob, home_box)
            assert overlap_area(expand_box(tbb, 8), home_box) == 0, (tbb, home_box)
            assert hints.get_attribute("data-corner") != "0"
            if scale == 1:
                page.screenshot(path=str(OUT / f"opts-blocks-home-{theme}.png"))
            # Closing tool removes opts -> hints returns home
            page.locator("[data-tool-anchor='text']").click()
            expect(opts).to_have_count(0)
            page.wait_for_timeout(60)
            expect(hints).to_have_attribute("data-corner", "0")

            assert not errors, errors
            page.close()
            results.append({"theme": theme, "scale": scale, "coreScenarios": True})

    # 5. Loupe (.capture__loupe) entering home corner while cursor stays outside home
    for theme in ("dark", "light"):
        page, errors = make_page(browser, theme=theme)
        hints = page.locator(".capture__shortcuts")
        page.mouse.move(1200, 20)
        page.wait_for_timeout(60)
        expect(hints).to_have_attribute("data-corner", "0")
        home_box = hints.bounding_box()
        # Put cursor above home corner so loupe extends down into home_box while cursor is >24px above home_box
        cursor_pt = (home_box["x"] + 20, home_box["y"] - 80)
        page.mouse.move(*cursor_pt)
        page.wait_for_timeout(80)
        loupe = page.locator(".capture__loupe")
        expect(loupe).to_be_visible()
        lb = loupe.bounding_box()
        assert overlap_area(lb, home_box) > 0, (lb, home_box)
        assert cursor_pt[1] < home_box["y"] - 16, (cursor_pt, home_box)
        assert hints.get_attribute("data-corner") != "0", (lb, home_box, hints.bounding_box())
        assert_no_overlap(hints.bounding_box(), lb, f"{theme} loupe")
        # Return home once cursor moves away
        page.mouse.move(1200, 20)
        page.wait_for_timeout(60)
        expect(hints).to_have_attribute("data-corner", "0")
        assert not errors, errors
        page.close()

    # 6. Quick-save menu (.capture__quick) overlapping bottom-right/home corner
    for theme in ("dark", "light"):
        page, errors = make_page(browser, theme=theme, viewport={"width": 680, "height": 900})
        hints = page.locator(".capture__shortcuts")
        tb = page.locator(".capture__toolbar")
        # Selection covering top-left/bottom-left so hints sits in corner 3 (bottom-right), or drag toolbar near bottom
        drag_mouse(page, (10, 600), (220, 880), steps=6)
        page.wait_for_timeout(60)
        # Move toolbar slightly up above bottom edge so quick menu opens downward into bottom-right
        grip = page.locator("[data-toolbar-grip]")
        gb = grip.bounding_box()
        page.mouse.move(gb["x"] + gb["width"] / 2, gb["y"] + gb["height"] / 2)
        page.mouse.down()
        page.mouse.move(30, 520, steps=6)
        page.mouse.up()
        page.wait_for_timeout(60)
        save_btn = page.get_by_title("Сохранить как файл", exact=True)
        save_btn.hover()
        quick = page.locator(".capture__quick")
        expect(quick).to_be_visible()
        page.wait_for_timeout(80)
        hb = hints.bounding_box()
        qb = quick.bounding_box()
        tbb = tb.bounding_box()
        assert_no_overlap(hb, qb, f"{theme} quick menu")
        assert_no_overlap(hb, tbb, f"{theme} quick toolbar")
        page.mouse.move(620, 60)
        expect(quick).to_have_count(0)
        assert not errors, errors
        page.close()

    # 7. Fullscreen (A) & narrow viewport (680x900)
    for theme in ("dark", "light"):
        page, errors = make_page(browser, theme=theme, viewport={"width": 680, "height": 900})
        hints = page.locator(".capture__shortcuts")
        tb = page.locator(".capture__toolbar")
        page.mouse.move(340, 200)
        page.keyboard.press("a")
        page.wait_for_timeout(80)
        hb = hints.bounding_box()
        tbb = tb.bounding_box()
        assert_inside_bounds(hb, {"x": 0, "y": 0, "width": 680, "height": 900}, f"{theme} fullscreen narrow")
        assert_no_overlap(hb, tbb, f"{theme} fullscreen narrow toolbar")
        page.screenshot(path=str(OUT / f"fullscreen-narrow-{theme}.png"))
        # Move cursor into hints corner -> dodges
        prev_corner = hints.get_attribute("data-corner")
        page.mouse.move(hb["x"] + hb["width"] / 2, hb["y"] + hb["height"] / 2)
        page.wait_for_timeout(60)
        assert hints.get_attribute("data-corner") != prev_corner
        assert_no_overlap(hints.bounding_box(), tbb, f"{theme} fullscreen narrow dodged toolbar")
        assert not errors, errors
        page.close()

    # 8. Dual-monitor (2 x 640x900)
    monitors = [
        {"x": -1600, "y": -200, "width": 640, "height": 900, "scale": 1},
        {"x": -960, "y": -200, "width": 640, "height": 900, "scale": 1},
    ]
    page, errors = make_page(browser, theme="dark", monitors=monitors)
    hints = page.locator(".capture__shortcuts")
    tb = page.locator(".capture__toolbar")
    frame = page.locator(".capture__frame")
    drag_mouse(page, (650, 700), (920, 885), steps=6)
    page.mouse.move(1100, 200)
    page.wait_for_timeout(60)
    hb = hints.bounding_box()
    assert_inside_bounds(hb, {"x": 640, "y": 0, "width": 640, "height": 900}, "dual monitor right")
    assert_no_overlap(hb, expand_box(frame.bounding_box(), 4), "dual monitor frame+handles")
    assert_no_overlap(hb, tb.bounding_box(), "dual monitor toolbar")
    assert hints.get_attribute("data-corner") != "0"
    assert not errors, errors
    page.close()

    browser.close()
    results.append({"loupeQuickFullscreenDualMonitor": True})

(OUT / "results.json").write_text(json.dumps(results, indent=2, ensure_ascii=False), encoding="utf-8")
print(json.dumps(results, ensure_ascii=False))
