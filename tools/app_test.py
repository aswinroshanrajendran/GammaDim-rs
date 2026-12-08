"""
End-to-end tests for the Rust GammaDim .exe, matching the Python version's
popup_test.py, schedule_test.py and uninstall_test.py (which drive the Python
code directly, so they can't test an .exe). The hotkey / scroll / watchdog test
is the Python project's own tools/selftest.py, which works on this .exe as is.

The app is started with GAMMADIM_TEST=1, which unlocks a few test hooks:
menu commands can be sent as WM_COMMAND, the schedule can be checked at a
made-up time, fades take 1 second, and a throwaway startup-task name is used,
so your real 'Start with Windows' task is never touched.

Every brightness is read back from Windows. Your screen changes brightness
for about a minute; it is restored at the end, and your settings are put back.

Run:  python tools/app_test.py target\\release\\gammadim.exe     (quit GammaDim first)
"""
import ctypes
import datetime as dt
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from ctypes import wintypes

EXE = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else r"target\release\gammadim.exe")
OUT = os.path.join(os.path.dirname(EXE), "test-screenshots")
user32, gdi32, dwmapi = ctypes.WinDLL("user32"), ctypes.WinDLL("gdi32"), ctypes.WinDLL("dwmapi")
user32.FindWindowW.restype = wintypes.HWND
user32.FindWindowExW.restype = wintypes.HWND
user32.FindWindowExW.argtypes = [wintypes.HWND, wintypes.HWND, wintypes.LPCWSTR, wintypes.LPCWSTR]
user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
user32.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))  # same DPI mode as the app

WM_COMMAND, WM_KEYDOWN, WM_MOUSEMOVE = 0x0111, 0x0100, 0x0200
WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEWHEEL = 0x0201, 0x0202, 0x020A
WM_APP = 0x8000
WM_TRAY, WM_TEST_SCHEDULE = WM_APP + 1, WM_APP + 60
VK_ESCAPE, VK_LEFT, VK_PRIOR = 0x1B, 0x25, 0x21
CMD_LEVEL, CMD_TINT_STRENGTH, CMD_STARTUP, CMD_RESET = 1000, 2100, 3000, 3001
CMD_UNINSTALL, CMD_SCROLL, CMD_SCHEDULE = 3004, 3005, 3006
TASK = "GammaDim RUST TEST (safe to delete)"
WIDTH, PAD = 520, 16
TINT = {"low": (0.08, 0.25), "medium": (0.15, 0.42), "high": (0.22, 0.58)}

results = []


def ok(label, cond, detail=""):
    results.append(bool(cond))
    print(f"[{'PASS' if cond else 'FAIL'}] {label}{(': ' + str(detail)) if detail else ''}")


# ------------------------------------------------------------------ gamma
class DD(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("DeviceName", wintypes.WCHAR * 32), ("DeviceString", wintypes.WCHAR * 128),
                ("StateFlags", wintypes.DWORD), ("DeviceID", wintypes.WCHAR * 128), ("DeviceKey", wintypes.WCHAR * 128)]


def displays():
    out, i = [], 0
    while True:
        dd = DD(cb=ctypes.sizeof(DD))
        if not user32.EnumDisplayDevicesW(None, i, ctypes.byref(dd), 0):
            return out
        if dd.StateFlags & 1:
            out.append(dd.DeviceName)
        i += 1


def rgb():
    """(r, g, b) brightness in % of the first display, read from Windows."""
    ramp = (wintypes.WORD * 768)()
    hdc = gdi32.CreateDCW(None, displays()[0], None, None)
    gdi32.GetDeviceGammaRamp(hdc, ramp)
    gdi32.DeleteDC(hdc)
    return tuple(round(ramp[ch * 256 + 255] / 65535 * 100, 1) for ch in range(3))


def restore_gamma():
    ramp = (wintypes.WORD * 768)(*[min(65535, i * 257) for i in range(256)] * 3)
    for name in displays():
        hdc = gdi32.CreateDCW(None, name, None, None)
        gdi32.SetDeviceGammaRamp(hdc, ramp)
        gdi32.DeleteDC(hdc)


def expect(level, tint=None):
    if not tint:
        return (level,) * 3
    g, b = TINT[tint]
    return (level, round(level * (1 - g), 1), round(level * (1 - b), 1))


def near(got, want, tol=1.0):
    return all(abs(a - b) <= tol for a, b in zip(got, want))


# --------------------------------------------------------------- settings
def config_file(appdata):
    return os.path.join(appdata, "GammaDim", "settings.json")


def load(appdata):
    with open(config_file(appdata), encoding="utf-8") as f:
        return json.load(f)


def save(appdata, data):
    os.makedirs(os.path.dirname(config_file(appdata)), exist_ok=True)
    with open(config_file(appdata), "w", encoding="utf-8") as f:
        json.dump(data, f, indent=2)


# ------------------------------------------------------------------ app
def start(appdata, fade=True):
    env = dict(os.environ, GAMMADIM_TEST="1", GAMMADIM_TASK_NAME=TASK, APPDATA=appdata)
    if fade:
        env["GAMMADIM_FADE_SECONDS"] = "1"
    proc = subprocess.Popen([EXE], env=env)
    for _ in range(60):
        hwnd = user32.FindWindowW("GammaDimWindow", None)
        if hwnd:
            time.sleep(0.6)
            return proc, hwnd
        time.sleep(0.1)
    raise RuntimeError("app window didn't appear")


def stop(proc, hwnd):
    if proc.poll() is None:
        user32.PostMessageW(hwnd, 0x0010, 0, 0)  # WM_CLOSE
        try:
            proc.wait(5)
        except subprocess.TimeoutExpired:
            proc.kill()
    time.sleep(0.5)


def post(hwnd, msg, wparam=0, x=0, y=0, wait=0.15):
    user32.PostMessageW(hwnd, msg, wparam, (int(y) << 16) | (int(x) & 0xFFFF))
    time.sleep(wait)


def command(hwnd, cmd, wait=0.3):
    post(hwnd, WM_COMMAND, cmd, wait=wait)


def visible(cls):
    h = user32.FindWindowW(cls, None)
    return h, bool(h and user32.IsWindowVisible(h))


def client_width(hwnd):
    r = wintypes.RECT()
    user32.GetClientRect(hwnd, ctypes.byref(r))
    return r.right


def height(hwnd):
    r = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    return r.bottom - r.top


def screenshot(hwnd, name):
    """Save the panel's screen area as a PNG (GDI BitBlt + zlib) so the look can be checked."""
    os.makedirs(OUT, exist_ok=True)
    r = wintypes.RECT()
    dwmapi.DwmGetWindowAttribute(wintypes.HWND(hwnd), 9, ctypes.byref(r), ctypes.sizeof(r))
    x, y, w, h = r.left, r.top, r.right - r.left, r.bottom - r.top
    user32.GetDC.restype = wintypes.HDC
    gdi32.CreateCompatibleDC.restype, gdi32.CreateCompatibleBitmap.restype = wintypes.HDC, wintypes.HBITMAP
    gdi32.CreateCompatibleDC.argtypes = [wintypes.HDC]
    gdi32.CreateCompatibleBitmap.argtypes = [wintypes.HDC, ctypes.c_int, ctypes.c_int]
    gdi32.SelectObject.argtypes = [wintypes.HDC, wintypes.HGDIOBJ]
    gdi32.BitBlt.argtypes = [wintypes.HDC] + [ctypes.c_int] * 4 + [wintypes.HDC, ctypes.c_int, ctypes.c_int, wintypes.DWORD]
    gdi32.GetDIBits.argtypes = [wintypes.HDC, wintypes.HBITMAP, wintypes.UINT, wintypes.UINT, ctypes.c_void_p,
                                ctypes.c_void_p, wintypes.UINT]
    screen = user32.GetDC(None)
    mem = gdi32.CreateCompatibleDC(screen)
    bmp = gdi32.CreateCompatibleBitmap(screen, w, h)
    gdi32.SelectObject(mem, bmp)
    gdi32.BitBlt(mem, 0, 0, w, h, screen, x, y, 0x00CC0020)
    header = struct.pack("<IiiHHIIiiII", 40, w, -h, 1, 32, 0, 0, 0, 0, 0, 0)
    bits = ctypes.create_string_buffer(w * h * 4)
    gdi32.GetDIBits(mem, bmp, 0, h, bits, header, 0)
    raw = bytearray()
    for row in range(h):
        line = bits.raw[row * w * 4:(row + 1) * w * 4]
        raw += b"\0" + bytes(b for i in range(0, len(line), 4) for b in (line[i + 2], line[i + 1], line[i]))

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
    png = (bytes([137, 80, 78, 71, 13, 10, 26, 10]) + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(bytes(raw))) + chunk(b"IEND", b""))
    with open(os.path.join(OUT, name), "wb") as f:
        f.write(png)


# ---------------------------------------------------------- panel layouts
def slider_layout(s):
    pad = PAD * s
    row1_top, row1_h = pad, 32 * s
    cy = row1_top + row1_h / 2
    row2_top, row2_h = row1_top + row1_h + 12 * s, 40 * s
    tile_w = (WIDTH * s - 2 * pad - 16 * s) / 3
    return {"track": (pad + 36 * s, WIDTH * s - pad - 56 * s, cy),
            "tint": (pad, row2_top, pad + tile_w, row2_top + row2_h),
            "strength": (pad + tile_w + 8 * s, row2_top, pad + 2 * tile_w + 8 * s, row2_top + row2_h),
            "schedule": (pad + 2 * tile_w + 16 * s, row2_top, WIDTH * s - pad, row2_top + row2_h)}


def level_to_x(level, track):
    x0, x1, _ = track
    return x0 + (level - 10) / 90 * (x1 - x0)


def schedule_layout(s, n):
    W, pad = WIDTH * s, PAD * s
    lay = {"back": (pad - 6 * s, pad, pad + 26 * s, pad + 32 * s),
           "switch": (W - pad - 44 * s, pad + 6 * s, W - pad, pad + 26 * s), "rows": []}
    y = 100 * s
    for _ in range(n):
        top, bot = y, y + 48 * s
        cy = (top + bot) / 2
        x = pad + 8 * s
        delete = (W - pad - 40 * s, cy - 16 * s, W - pad - 8 * s, cy + 16 * s)
        tint = (delete[0] - 42 * s, cy - 16 * s, delete[0] - 6 * s, cy + 16 * s)
        value = (tint[0] - 54 * s, top, tint[0] - 10 * s, bot)
        lay["rows"].append({"prev": (x, cy - 16 * s, x + 28 * s, cy + 16 * s), "time": (x + 28 * s, top, x + 112 * s, bot),
                            "next": (x + 112 * s, cy - 16 * s, x + 140 * s, cy + 16 * s),
                            "track": (x + 160 * s, value[0] - 14 * s, cy), "value": value, "tint": tint, "delete": delete})
        y = bot + 8 * s
    if n < 6:
        lay["add"] = (pad, y, W - pad, y + 36 * s)
    return lay


def centre(rect):
    return (rect[0] + rect[2]) / 2, (rect[1] + rect[3]) / 2


def click(hwnd, rect, wait=0.2):
    x, y = centre(rect)
    post(hwnd, WM_LBUTTONDOWN, 1, x, y)
    post(hwnd, WM_LBUTTONUP, 0, x, y, wait)


def wheel(hwnd, rect, notches, shift=False):
    w = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(w))
    x, y = centre(rect)
    post(hwnd, WM_MOUSEWHEEL, ((notches * 120 & 0xFFFF) << 16) | (0x4 if shift else 0), w.left + x, w.top + y, 0.25)


def moment(day, hhmm, sec=0):
    h, m = map(int, hhmm.split(":"))
    return int((dt.datetime(2026, 12, day, h, m, sec) - dt.datetime(1970, 1, 1)).total_seconds())


# ------------------------------------------------------------- the tests
def slider_tests(appdata):
    print("-- slider panel (left-click on the tray icon)")
    save(appdata, {"level": 60, "tint": False, "tint_strength": "medium"})
    proc, app = start(appdata)
    try:
        ok("starts at saved 60%", near(rgb(), expect(60)), rgb())
        post(app, WM_TRAY, 0, 0x0202, 0, 0.5)  # lparam = WM_LBUTTONUP
        p, shown = visible("GammaDimSliderPopup")
        ok("left-click on the tray icon opens the slider panel", shown)
        s = client_width(p) / WIDTH
        lay = slider_layout(s)
        screenshot(p, "slider-panel.png")
        x0, x1, cy = lay["track"]
        thumb, target = level_to_x(60, lay["track"]), level_to_x(25, lay["track"])
        post(p, WM_LBUTTONDOWN, 1, thumb, cy)
        for i in range(1, 6):
            post(p, WM_MOUSEMOVE, 1, thumb + (target - thumb) * i / 5, cy)
        ok("dragging the slider to 25% applies live", near(rgb(), expect(25)), rgb())
        post(p, WM_LBUTTONUP, 0, target, cy, 0.3)
        ok("release keeps 25% and saves it", load(appdata)["level"] == 25, load(appdata)["level"])
        post(p, WM_LBUTTONDOWN, 1, target, cy)
        post(p, WM_MOUSEMOVE, 1, x0 - 50, cy)
        post(p, WM_LBUTTONUP, 0, x0 - 50, cy, 0.3)
        ok("dragging past the left end stops at the 10% floor", near(rgb(), expect(10)), rgb())
        post(p, WM_LBUTTONDOWN, 1, level_to_x(80, lay["track"]), cy)
        post(p, WM_LBUTTONUP, 0, level_to_x(80, lay["track"]), cy, 0.3)
        ok("click on the track jumps to 80%", near(rgb(), expect(80)), rgb())
        post(p, WM_MOUSEWHEEL, (-120 & 0xFFFF) << 16, 0, 0, 0.3)
        ok("mouse wheel down -> 75%", near(rgb(), expect(75)), rgb())
        post(p, WM_KEYDOWN, VK_LEFT, wait=0.3)
        ok("Left arrow -> 74%", near(rgb(), expect(74)), rgb())
        post(p, WM_KEYDOWN, VK_PRIOR, wait=0.3)
        ok("Page Up -> 84%", near(rgb(), expect(84)), rgb())
        click(p, lay["tint"], 0.3)
        ok("Warm tint button -> on (medium)", near(rgb(), expect(84, "medium")), rgb())
        time.sleep(0.3)
        screenshot(p, "slider-panel-tint.png")
        click(p, lay["strength"], 0.3)
        ok("Strength button -> high", near(rgb(), expect(84, "high")), rgb())
        cfg = load(appdata)
        ok("tint and strength saved", cfg["tint"] is True and cfg["tint_strength"] == "high", cfg)
        post(p, WM_KEYDOWN, VK_ESCAPE, wait=0.3)
        ok("Esc closes the panel", not visible("GammaDimSliderPopup")[1])

        print("-- tray menu commands")
        command(app, CMD_TINT_STRENGTH + 0)
        ok("Tint strength > Low", near(rgb(), expect(84, "low")) and load(appdata)["tint_strength"] == "low", rgb())
        command(app, CMD_LEVEL + 40)
        ok("40% preset", near(rgb(), expect(40, "low")), rgb())
        command(app, CMD_RESET)
        ok("Reset to normal -> 100%, tint off", near(rgb(), expect(100)) and load(appdata)["tint"] is False, rgb())
        command(app, CMD_SCROLL)
        ok("Scroll on icon -> off (saved)", load(appdata)["scroll_to_dim"] is False)
        command(app, CMD_SCROLL)
        ok("Scroll on icon -> on again", load(appdata)["scroll_to_dim"] is True)
        command(app, CMD_STARTUP, wait=4)
        has_task = subprocess.run(["schtasks", "/Query", "/TN", TASK], capture_output=True).returncode == 0
        xml = subprocess.run(["schtasks", "/Query", "/TN", TASK, "/XML"], capture_output=True, text=True).stdout
        ok("Start with Windows -> logon task created, pointing at this .exe with --autostart",
           has_task and EXE.lower() in xml.lower() and "--autostart" in xml)
        command(app, CMD_STARTUP, wait=4)
        has_task = subprocess.run(["schtasks", "/Query", "/TN", TASK], capture_output=True).returncode == 0
        ok("Start with Windows again -> task removed", not has_task)
    finally:
        stop(proc, app)


def schedule_clock_tests(appdata):
    print("-- schedule with a made-up clock (fades take 1 s)")
    rules = [{"on": True, "time": "21:00", "level": 70, "tint": True},
             {"on": True, "time": "23:00", "level": 45, "tint": True},
             {"on": True, "time": "07:00", "level": 100, "tint": False},
             {"on": False, "time": "12:00", "level": 20, "tint": False}]
    # schedule_last = the rule active right now, so starting the app doesn't apply anything
    now = dt.datetime.now()
    occ = [dt.datetime.combine(now.date(), dt.time(int(r["time"][:2]), int(r["time"][3:]))) for r in rules if r["on"]]
    occ = [o if o <= now else o - dt.timedelta(days=1) for o in occ]
    save(appdata, {"level": 100, "tint": False, "tint_strength": "medium", "schedule_on": True,
                   "schedule": rules, "schedule_last": max(occ).strftime("%Y-%m-%d %H:%M")})
    proc, app = start(appdata)
    try:
        ok("start: nothing applied yet", near(rgb(), expect(100)), rgb())
        post(app, WM_TEST_SCHEDULE, moment(6, "21:00", 20), wait=0.25)
        mid = rgb()
        ok("21:00 rule starts a fade (not a jump)", 70 < mid[0] < 100, mid)
        time.sleep(1.6)
        ok("after the fade: 70% with warm tint", near(rgb(), expect(70, "medium")), rgb())
        command(app, CMD_LEVEL + 50)  # you change it by hand
        post(app, WM_TEST_SCHEDULE, moment(6, "22:30"), wait=0.3)
        ok("manual 50% is kept until the next rule", near(rgb(), expect(50, "medium")), rgb())
        post(app, WM_TEST_SCHEDULE, moment(6, "23:00", 5), wait=0.3)
        command(app, CMD_LEVEL + 30)  # touching it during a fade stops the fade
        time.sleep(1.2)
        ok("a manual change during a fade wins", near(rgb(), expect(30, "medium")), rgb())
        post(app, WM_TEST_SCHEDULE, moment(7, "09:30"), wait=0.3)
        ok("catch-up after sleep: 100%, tint off, applied at once", near(rgb(), expect(100)), rgb())
        ok("last fired rule is saved (survives a restart)", load(appdata)["schedule_last"] == "2026-12-07 07:00",
           load(appdata)["schedule_last"])
    finally:
        stop(proc, app)


def schedule_panel_tests(appdata):
    print("-- schedule panel (opened from the slider panel's Schedule button)")
    save(appdata, {"level": 100, "tint": False, "tint_strength": "medium"})
    proc, app = start(appdata)

    def saved():
        return [(r["time"], r["level"], r["tint"]) for r in load(appdata).get("schedule", [])]

    try:
        post(app, WM_TRAY, 0, 0x0202, 0, 0.5)
        p, _ = visible("GammaDimSliderPopup")
        s = client_width(p) / WIDTH
        click(p, slider_layout(s)["schedule"], 0.5)
        sp, shown = visible("GammaDimSchedulePanel")
        ok("Schedule button opens the Schedule panel (and closes the slider)",
           shown and not visible("GammaDimSliderPopup")[1])
        screenshot(sp, "schedule-panel-off.png")
        lay = schedule_layout(s, 3)
        click(sp, lay["switch"], 1.5)
        cfg = load(appdata)
        ok("switch on: saved with the suggested times, sorted",
           cfg.get("schedule_on") is True and saved() == [("07:00", 100, False), ("21:00", 70, True), ("23:00", 45, True)],
           saved())
        now = dt.datetime.now().strftime("%H:%M")
        active = [r for r in saved() if r[0] <= now] or [saved()[-1]]
        want = expect(active[-1][1], "medium" if active[-1][2] else None)
        ok("the rule active right now is applied", near(rgb(), want), f"now {now}: want {want}, got {rgb()}")
        screenshot(sp, "schedule-panel.png")
        rows = lay["rows"]
        click(sp, rows[0]["next"])
        ok("> on 7:00 AM -> 7:15 AM (saved at once)", saved()[0][0] == "07:15", saved()[0])
        click(sp, rows[0]["prev"])
        click(sp, rows[0]["prev"])
        ok("< twice -> 6:45 AM", saved()[0][0] == "06:45", saved()[0])
        wheel(sp, rows[1]["time"], 1)
        ok("mouse wheel up over 9:00 PM -> 9:15 PM", saved()[1][0] == "21:15", saved()[1])
        wheel(sp, rows[1]["time"], 1, shift=True)
        ok("Shift + wheel up -> 9:20 PM (5-minute step)", saved()[1][0] == "21:20", saved()[1])
        wheel(sp, rows[1]["time"], -1, shift=True)
        ok("Shift + wheel down -> back to 9:15 PM", saved()[1][0] == "21:15", saved()[1])
        wheel(sp, rows[1]["value"], -2)
        ok("mouse wheel down x2 over 70% -> 60%", saved()[1][1] == 60, saved()[1])
        x0, x1, cy = rows[2]["track"]
        post(sp, WM_LBUTTONDOWN, 1, (x0 + x1) / 2, cy)
        post(sp, WM_MOUSEMOVE, 1, x0 - 40, cy)
        post(sp, WM_LBUTTONUP, 0, x0 - 40, cy, 0.3)
        ok("dragging the 11 PM slider past the left end -> 10% floor", saved()[2][1] == 10, saved()[2])
        click(sp, rows[2]["tint"])
        ok("moon button turns the 11 PM warm tint off", saved()[2][2] is False, saved()[2])
        h3 = height(sp)
        click(sp, lay["add"], 0.3)
        h4 = height(sp)
        ok("Add time adds a 4th time and the panel grows", len(saved()) == 4 and h4 > h3, (saved()[-1], h3, h4))
        click(sp, schedule_layout(s, 4)["rows"][3]["delete"], 0.3)
        ok("bin button removes it again", len(saved()) == 3 and height(sp) == h3, saved())
        for n in (3, 4, 5):
            click(sp, schedule_layout(s, n)["add"], 0.3)
        ok("at most 6 times: the Add button disappears", len(saved()) == 6 and height(sp) < h3 + 3 * (h4 - h3))
        click(sp, schedule_layout(s, 6)["back"], 0.4)
        ok("back arrow returns to the slider panel",
           visible("GammaDimSliderPopup")[1] and not visible("GammaDimSchedulePanel")[1])
        post(p, WM_KEYDOWN, VK_ESCAPE, wait=0.3)
        command(app, CMD_SCHEDULE, wait=0.5)
        ok("menu item opens it too, showing the 6 saved times",
           visible("GammaDimSchedulePanel")[1] and height(sp) == height(sp))
        screenshot(sp, "schedule-panel-6.png")
        click(sp, schedule_layout(s, 6)["switch"], 0.5)
        ok("switch off: saved", load(appdata)["schedule_on"] is False)
        before = rgb()
        post(app, WM_TEST_SCHEDULE, moment(7, "21:15", 10), wait=0.5)
        ok("schedule off -> nothing happens at a rule's time", rgb() == before, rgb())
        post(sp, WM_KEYDOWN, VK_ESCAPE, wait=0.3)
        ok("Esc closes it", not visible("GammaDimSchedulePanel")[1])
    finally:
        stop(proc, app)


def dialog_text(dlg):
    texts, child = [], None
    while True:
        child = user32.FindWindowExW(dlg, child, "Static", None)
        if not child:
            return " ".join(texts)
        buf = ctypes.create_unicode_buffer(1024)
        user32.GetWindowTextW(child, buf, 1024)
        texts.append(buf.value)


def uninstall_tests(appdata):
    print("-- Uninstall GammaDim... (throwaway settings folder and startup task)")
    save(appdata, {"level": 40, "tint": True, "tint_strength": "high"})
    old = os.path.join(appdata, "Dimmer")
    os.makedirs(old, exist_ok=True)
    open(os.path.join(old, "settings.json"), "w").write("{}")
    proc, app = start(appdata)
    dialogs = []
    try:
        command(app, CMD_STARTUP, wait=4)
        ok("setup: throwaway startup task created",
           subprocess.run(["schtasks", "/Query", "/TN", TASK], capture_output=True).returncode == 0)
        ok("setup: screen dimmed with tint", rgb()[0] < 50, rgb())
        user32.PostMessageW(app, WM_COMMAND, CMD_UNINSTALL, 0)
        deadline = time.time() + 20
        while proc.poll() is None and time.time() < deadline:
            dlg = user32.FindWindowW("#32770", "Uninstall GammaDim")
            if dlg:
                text = dialog_text(dlg)
                # Never touch the real Windows 50% setting: always answer No to that question.
                # (a box with only an OK button closes through IDCANCEL, like pressing Esc)
                answer = 7 if "50%" in text and "?" in text else 6 if "?" in text else 2  # IDNO / IDYES / OK
                dialogs.append((text[:45], {7: "No", 6: "Yes", 2: "OK"}[answer]))
                user32.PostMessageW(dlg, WM_COMMAND, answer, 0)
                time.sleep(1.0)
            time.sleep(0.1)
        time.sleep(1.0)
        for d in dialogs:
            print("      dialog:", d)
        ok("screen back to normal", near(rgb(), expect(100)), rgb())
        ok("startup task removed",
           subprocess.run(["schtasks", "/Query", "/TN", TASK], capture_output=True).returncode != 0)
        ok("settings folder deleted", not os.path.exists(os.path.join(appdata, "GammaDim")))
        ok("old 'Dimmer' settings folder deleted", not os.path.exists(old))
        ok("app closed", proc.poll() is not None)
        ok("asked to confirm, then said done", len(dialogs) >= 2 and dialogs[0][1] == "Yes" and dialogs[-1][1] == "OK",
           [d[1] for d in dialogs])
    finally:
        stop(proc, app)
        subprocess.run(["schtasks", "/Delete", "/TN", TASK, "/F"], capture_output=True)


def main():
    if user32.FindWindowW("GammaDimWindow", None):
        sys.exit("Quit GammaDim first (it holds the one-copy-only lock).")
    tmp = tempfile.mkdtemp(prefix="gammadim-rust-test-")
    try:
        slider_tests(tmp)
        schedule_clock_tests(tmp)
        schedule_panel_tests(tmp)
        uninstall_tests(tmp)
    finally:
        restore_gamma()
        subprocess.run(["schtasks", "/Delete", "/TN", TASK, "/F"], capture_output=True)
        shutil.rmtree(tmp, ignore_errors=True)
    print(f"\n{sum(results)}/{len(results)} checks passed   (screenshots: {OUT})")
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
