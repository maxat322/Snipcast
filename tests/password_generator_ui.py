"""Password generator command UI tests with deterministic Tauri bridge."""
import ast, os
from pathlib import Path
from playwright.sync_api import sync_playwright, expect

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / '.qa-work/password-generator-ui'
OUT.mkdir(parents=True, exist_ok=True)
BASE = os.environ.get('SNIPCAST_COMMANDS_TEST_URL', 'http://127.0.0.1:1420')

tree = ast.parse((ROOT / 'tests/commands_ui.py').read_text(encoding='utf8'))
BRIDGE = next(
    ast.literal_eval(n.value)
    for n in tree.body
    if isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == 'BRIDGE' for t in n.targets)
)

with sync_playwright() as p:
    browser = p.chromium.launch(headless=True, channel='msedge')
    errors = []

    # 1. Standalone command-tool panel (direct open via hotkey — compact 728x256)
    page = browser.new_page(viewport={'width': 728, 'height': 256})
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.add_init_script('(' + BRIDGE + ')()')
    page.goto(BASE + '/?snipcast=command-tool')
    page.wait_for_load_state('networkidle')

    page.evaluate("qa.events['snipcast://commands-open']({payload:{id:1,section:'password'}})")
    page.wait_for_function("qa.calls.some(c=>c.command==='snipcast_commands_ready'&&c.args.id===1)")

    val = page.get_by_test_id('password-value')
    length_el = page.get_by_test_id('password-length')
    expect(val).to_be_visible()
    expect(length_el).to_have_text('8')
    expect(page.get_by_role('button', name='Назад', exact=True)).to_have_count(0)
    expect(page.locator('footer.palette__hints')).to_contain_text('длина')
    expect(page.locator('footer.palette__hints')).to_contain_text('вставить')
    expect(page.locator('footer.palette__hints')).to_contain_text('обновить')

    # Single-row controls bar: strength, length stepper, and character chips share one vertical center
    def assert_single_row():
        boxes = [
            page.locator('.commands__password-meta').bounding_box(),
            page.locator('.commands__password-stepper').bounding_box(),
            page.locator('.commands__password-chips').bounding_box(),
        ]
        centers = [b['y'] + b['height'] / 2 for b in boxes]
        assert max(centers) - min(centers) < 3, f'Controls not on single row: {boxes}'
    assert_single_row()

    initial = val.inner_text()
    assert len(initial) == 8, f'Expected length 8, got {initial!r}'
    assert page.evaluate('document.querySelector(".commands__password").scrollHeight <= document.querySelector(".commands__password").clientHeight')
    assert page.evaluate("qa.calls.some(c=>c.command==='snipcast_commands_window_mode'&&c.args.compact===true)")
    page.screenshot(path=str(OUT / 'password-dark-default.png'))

    # ArrowUp increases length, ArrowDown decreases length
    page.keyboard.press('ArrowUp')
    expect(length_el).to_have_text('9')
    assert len(val.inner_text()) == 9

    for _ in range(3):
        page.keyboard.press('ArrowUp')
    expect(length_el).to_have_text('12')
    assert len(val.inner_text()) == 12

    page.keyboard.press('ArrowDown')
    expect(length_el).to_have_text('11')
    assert len(val.inner_text()) == 11

    # Clamps at minimum length 4
    for _ in range(12):
        page.keyboard.press('ArrowDown')
    expect(length_el).to_have_text('4')
    assert len(val.inner_text()) == 4

    # Reset back to 8 via ArrowUp
    for _ in range(4):
        page.keyboard.press('ArrowUp')
    expect(length_el).to_have_text('8')

    # Tab regenerates password without moving focus away
    before_tab = val.inner_text()
    page.keyboard.press('Tab')
    after_tab = val.inner_text()
    assert len(after_tab) == 8 and after_tab != before_tab, (before_tab, after_tab)

    # Clicking character chips works and never disables the last active one
    page.get_by_role('switch', name='Спецсимволы').click()
    page.get_by_role('switch', name='Заглавные буквы').click()
    page.get_by_role('switch', name='Строчные буквы').click()
    digits_chip = page.get_by_role('switch', name='Цифры')
    expect(digits_chip).to_have_attribute('aria-checked', 'true')
    expect(digits_chip).to_be_disabled()
    digits_pw = val.inner_text()
    assert digits_pw.isdigit() and len(digits_pw) == 8, digits_pw

    # Re-enable all sets
    page.get_by_role('switch', name='Спецсимволы').click()
    page.get_by_role('switch', name='Заглавные буквы').click()
    page.get_by_role('switch', name='Строчные буквы').click()

    # Enter copies, closes and pastes (paste: true)
    page.evaluate('qa.calls=[]')
    expected_pw = val.inner_text()
    page.keyboard.press('Enter')
    page.wait_for_function("qa.calls.some(c=>c.command==='snipcast_commands_text')")
    call = page.evaluate("qa.calls.find(c=>c.command==='snipcast_commands_text')")
    assert call['args']['text'] == expected_pw, call
    assert call['args']['paste'] is True, call
    assert call['args']['usageId'] == 'password', call

    # Ctrl+Enter copies and hides without pasting
    page.evaluate('qa.calls=[]')
    expected_pw = val.inner_text()
    page.keyboard.press('Control+Enter')
    page.wait_for_function("qa.calls.some(c=>c.command==='snipcast_commands_text')")
    call = page.evaluate("qa.calls.find(c=>c.command==='snipcast_commands_text')")
    assert call['args']['text'] == expected_pw and call['args']['paste'] is False, call
    page.wait_for_function("qa.calls.some(c=>c.command==='snipcast_commands_hide')")

    # Light theme + long password (40 chars) + min viewport check (no horizontal overflow)
    for _ in range(32):
        page.keyboard.press('ArrowUp')
    expect(length_el).to_have_text('40')
    assert len(val.inner_text()) == 40
    page.evaluate("document.documentElement.dataset.appTheme='light'")
    page.wait_for_timeout(200)
    page.screenshot(path=str(OUT / 'password-light-long.png'))
    page.set_viewport_size({'width': 624, 'height': 256})
    assert page.evaluate('document.documentElement.scrollWidth <= document.documentElement.clientWidth')
    assert page.evaluate('document.querySelector(".commands__password").scrollHeight <= document.querySelector(".commands__password").clientHeight')
    assert_single_row()
    page.screenshot(path=str(OUT / 'password-light-min.png'))
    page.close()

    # 2. Embedded inside main palette (open via search: Esc closes palette, Back button returns)
    ext = r'''(()=>{const orig=window.__TAURI_INTERNALS__.invoke;window.__TAURI_INTERNALS__.invoke=async(c,a={})=>{if(c==='snipcast_list_templates')return [];return orig(c,a)}})()'''
    pal = browser.new_page(viewport={'width': 728, 'height': 400})
    pal.on('pageerror', lambda e: errors.append(str(e)))
    pal.add_init_script('(' + BRIDGE + ')();' + ext)
    pal.goto(BASE)
    pal.wait_for_load_state('networkidle')
    search = pal.get_by_role('textbox')
    search.fill('парол')
    expect(pal.get_by_role('option', name='Генератор пароля Команда')).to_be_visible()
    search.press('Enter')
    expect(pal.get_by_test_id('password-length')).to_have_text('8')
    expect(pal.get_by_role('button', name='Назад', exact=True)).to_be_visible()
    expect(pal.locator('footer.palette__hints')).to_contain_text('закрыть')
    assert 'назад Esc' not in pal.locator('footer.palette__hints').inner_text()
    pal.wait_for_function("qa.calls.some(c=>c.command==='snipcast_commands_window_mode'&&c.args.compact===true)")
    pal.set_viewport_size({'width': 728, 'height': 256})
    pal.screenshot(path=str(OUT / 'password-embedded-dark.png'))
    pal.evaluate('qa.calls=[]')
    pal.keyboard.press('Escape')
    pal.wait_for_function("qa.calls.some(c=>c.command==='palette_hide')")
    pal.get_by_role('button', name='Назад', exact=True).click()
    expect(search).to_be_visible()
    pal.wait_for_function("qa.calls.some(c=>c.command==='snipcast_commands_window_mode'&&c.args.compact===false)")
    pal.close()

    # 3. Settings page: command appears in list and subpage works
    settings = browser.new_page(viewport={'width': 880, 'height': 640})
    settings.on('pageerror', lambda e: errors.append(str(e)))
    settings.add_init_script('(' + BRIDGE + ')()')
    settings.goto(BASE + '/?snipcast=settings')
    settings.wait_for_load_state('networkidle')
    settings.get_by_role('button', name='Команды', exact=True).click()
    panel = settings.locator('.commands-settings')
    expect(panel.locator('.commands-settings__name strong')).to_have_text([
        'Приложения', 'Буфер обмена', 'Emoji', 'Переводчик', 'Калькулятор', 'Генератор пароля'
    ])
    settings.screenshot(path=str(OUT / 'settings-commands-dark.png'))
    panel.get_by_role('button', name='Настроить: Генератор пароля').click()
    expect(panel.get_by_role('heading', name='Генератор пароля')).to_be_visible()
    len_input = panel.get_by_label('Длина по умолчанию')
    expect(len_input).to_have_value('8')
    len_input.fill('16')
    len_input.blur()
    settings.wait_for_function("qa.config.commands.passwordLength === 16")
    settings.screenshot(path=str(OUT / 'settings-password-subpage.png'))
    settings.close()

    assert not errors, errors
    browser.close()

print('PASS password generator UI tests')
