"""Verify capture toolbar drag handle: 1:1 drag, bounds clamping, popover tracking/flipping, cancel, reset, keyboard, and text preservation."""
import ast
import base64
import io
import json
from pathlib import Path
from PIL import Image
from playwright.sync_api import sync_playwright, expect

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / ".qa-work" / "capture-toolbar-drag-ui"
OUT.mkdir(parents=True, exist_ok=True)

tree = ast.parse((ROOT / "tests/capture_assist.py").read_text(encoding="utf-8"))
BRIDGE = next(
    ast.literal_eval(n.value)
    for n in tree.body
    if isinstance(n, ast.Assign) and any(getattr(t, "id", None) == "BRIDGE" for t in n.targets)
)
BRIDGE = BRIDGE.replace(
    "if(command==='snipcast_capture_info')",
    "if(command==='snipcast_capture_history_list')return [];if(command==='snipcast_capture_move_cursor'){window.__cursorMoves=(window.__cursorMoves||0)+1;return {x:0,y:0};}if(command==='snipcast_capture_info')",
)


def make_page(browser, theme="dark", scale=1):
    source = Image.new("RGB", (round(1280 * scale), round(900 * scale)), (24, 28, 38))
    buf = io.BytesIO()
    source.save(buf, format="PNG")
    page = browser.new_page(viewport={"width": 1280, "height": 900}, device_scale_factor=scale)
    errors = []
    page.on("pageerror", lambda err: errors.append(str(err)))
    page.set_default_timeout(5000)
    page.add_init_script(
        f"({BRIDGE})({json.dumps(dict(png=base64.b64encode(buf.getvalue()).decode(), scale=scale, theme=theme))})"
    )
    page.goto("http://127.0.0.1:1420/?snipcast=capture")
    page.wait_for_function("document.querySelector('.capture--presented')")
    return page, errors


def drag_mouse(page, start, end, steps=8):
    page.mouse.move(start[0], start[1])
    page.mouse.down()
    page.mouse.move(end[0], end[1], steps=steps)
    page.mouse.up()


results = []
with sync_playwright() as p:
    browser = p.chromium.launch(headless=True)
    for theme in ("dark", "light"):
        for scale in (1, 1.5):
            page, errors = make_page(browser, theme=theme, scale=scale)
            drag_mouse(page, (260, 180), (960, 620), steps=6)
            tb = page.locator(".capture__toolbar")
            grip = page.locator("[data-toolbar-grip]")
            expect(tb).to_be_visible()
            expect(grip).to_be_visible()

            # Grip sits at the leading edge before the first button, and is not a <button>
            first_btn = tb.locator("button").first
            gb = grip.bounding_box()
            fb = first_btn.bounding_box()
            assert gb["x"] + gb["width"] <= fb["x"] + 1, (gb, fb)
            assert grip.evaluate("el => el.tagName") != "BUTTON"
            assert grip.evaluate("el => getComputedStyle(el).cursor") == "grab"

            # Open "Фигура" tool so the options popover is open while dragging
            page.locator("[data-tool-anchor='rect']").click()
            opts = page.locator(".capture__opts")
            expect(opts).to_be_visible()
            page.wait_for_timeout(60)

            auto_tb = tb.bounding_box()
            if scale == 1:
                page.screenshot(path=str(OUT / f"{theme}-before.png"))

            # Drag 1:1 by the handle toward the top-left
            gb = grip.bounding_box()
            start = (gb["x"] + gb["width"] / 2, gb["y"] + gb["height"] / 2)
            dx, dy = -120, -480
            page.mouse.move(*start)
            page.mouse.down()
            expect(tb).to_have_class("capture__toolbar is-dragging")
            expect(page.locator(".capture")).to_have_class("capture capture--presented capture--toolbar-dragging")
            page.mouse.move(start[0] + dx, start[1] + dy, steps=8)
            page.mouse.up()
            expect(tb).not_to_have_class("capture__toolbar is-dragging")
            page.wait_for_timeout(40)

            moved_tb = tb.bounding_box()
            moved_opts = opts.bounding_box()
            assert abs(moved_tb["x"] - max(8, auto_tb["x"] + dx)) <= 2, (auto_tb, moved_tb)
            assert abs(moved_tb["y"] - max(8, auto_tb["y"] + dy)) <= 2, (auto_tb, moved_tb)
            # Options popover moved together with toolbar and stayed inside viewport
            assert moved_opts["y"] >= moved_tb["y"] + moved_tb["height"] + 6, (moved_tb, moved_opts)
            assert moved_opts["y"] + moved_opts["height"] <= 900 - 7, moved_opts
            if scale == 1:
                page.screenshot(path=str(OUT / f"{theme}-moved-top.png"))

            # Drag to the bottom-right corner beyond viewport -> clamps inside 8px margin and flips opts above
            gb = grip.bounding_box()
            drag_mouse(page, (gb["x"] + gb["width"] / 2, gb["y"] + gb["height"] / 2), (1600, 1200))
            page.wait_for_timeout(40)
            clamped_tb = tb.bounding_box()
            clamped_opts = opts.bounding_box()
            assert clamped_tb["x"] >= 7.5 and clamped_tb["x"] + clamped_tb["width"] <= 1280 - 7.5, clamped_tb
            assert clamped_tb["y"] >= 7.5 and clamped_tb["y"] + clamped_tb["height"] <= 900 - 7.5, clamped_tb
            assert clamped_opts["y"] + clamped_opts["height"] <= clamped_tb["y"] - 6, (clamped_tb, clamped_opts)
            assert clamped_opts["y"] >= 7.5, clamped_opts
            if scale == 1:
                page.screenshot(path=str(OUT / f"{theme}-moved-bottom.png"))

            # Switching tools keeps custom toolbar position
            page.locator("[data-tool-anchor='arrow']").click()
            page.wait_for_timeout(30)
            after_tool_tb = tb.bounding_box()
            assert abs(after_tool_tb["y"] - clamped_tb["y"]) <= 2, (clamped_tb, after_tool_tb)

            # Pressing Escape mid-drag cancels drag and restores pre-drag position without closing capture
            gb = grip.bounding_box()
            before_esc = tb.bounding_box()
            page.mouse.move(gb["x"] + gb["width"] / 2, gb["y"] + gb["height"] / 2)
            page.mouse.down()
            page.mouse.move(200, 200, steps=6)
            page.keyboard.press("Escape")
            page.mouse.up()
            page.wait_for_timeout(30)
            after_esc = tb.bounding_box()
            assert abs(after_esc["x"] - before_esc["x"]) <= 2 and abs(after_esc["y"] - before_esc["y"]) <= 2, (
                before_esc,
                after_esc,
            )

            # Double-click on grip resets to automatic position
            gb = grip.bounding_box()
            page.mouse.dblclick(gb["x"] + gb["width"] / 2, gb["y"] + gb["height"] / 2)
            page.wait_for_timeout(40)
            reset_tb = tb.bounding_box()
            assert abs(reset_tb["x"] - auto_tb["x"]) <= 2, (auto_tb, reset_tb)

            # Keyboard move via arrows when grip is focused (without triggering cursor move command)
            grip.focus()
            before_key = tb.bounding_box()
            page.keyboard.press("ArrowUp")
            page.keyboard.press("Shift+ArrowLeft")
            page.wait_for_timeout(30)
            after_key = tb.bounding_box()
            assert abs(after_key["y"] - (before_key["y"] - 16)) <= 2, (before_key, after_key)
            assert abs(after_key["x"] - (before_key["x"] - 40)) <= 2, (before_key, after_key)
            assert (page.evaluate("window.__cursorMoves || 0")) == 0
            page.keyboard.press("Home")
            page.wait_for_timeout(30)
            assert abs(tb.bounding_box()["x"] - before_key["x"]) <= 2

            # Dragging toolbar while editing text keeps the text editor open and focused
            page.locator("[data-tool-anchor='text']").click()
            page.mouse.click(400, 320)
            editor = page.locator(".capture__text-edit")
            expect(editor).to_be_visible()
            editor.fill("Проверка текста")
            gb = grip.bounding_box()
            drag_mouse(page, (gb["x"] + gb["width"] / 2, gb["y"] + gb["height"] / 2), (gb["x"] + 60, 120))
            expect(editor).to_be_visible()
            assert editor.input_value() == "Проверка текста"
            page.keyboard.press("Escape")  # cancel text edit

            # Drawing a brand-new selection resets toolbar back to auto position
            page.locator("[data-tool-anchor='text']").click()  # turn off tool if active
            if page.locator(".capture__btn.is-active").count() > 0:
                page.locator(".capture__btn.is-active").click()
            drag_mouse(page, (120, 120), (500, 340), steps=6)
            page.wait_for_timeout(40)
            new_tb = tb.bounding_box()
            assert new_tb["y"] >= 340, new_tb

            assert not errors, errors
            results.append({"theme": theme, "scale": scale, "passed": True})
            page.close()
    browser.close()

(OUT / "results.json").write_text(json.dumps(results, indent=2), encoding="utf-8")
print(json.dumps(results))
