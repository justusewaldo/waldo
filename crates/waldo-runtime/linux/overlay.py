#!/usr/bin/env python3
"""waldo-overlay for Linux: Waldo at work, drawn over every display via GTK3 + WebKit2.

Runs on XWayland (GDK_BACKEND=x11) when available so override-redirect RGBA windows
render transparently, click-through, and always-on-top above native Wayland windows
on GNOME/Mutter, KDE, and X11 alike. Uses the exact same overlay.html / WaldoMotion
rig as macOS and speaks the identical line-oriented JSON stdio + Unix socket protocol.
"""

import argparse
import datetime
import json
import os
import signal
import socket
import sys
import threading
import time

# Must be set before importing GTK/Gdk so the overlay uses an X11 RGBA override-redirect
# surface (composited above native Wayland windows on Mutter) and never registers itself
# as an accessible window in AT-SPI2.
if os.environ.get("DISPLAY"):
    os.environ["GDK_BACKEND"] = "x11"
os.environ["NO_AT_BRIDGE"] = "1"

import cairo
import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import Gdk, GLib, Gtk, WebKit2


def iso_now():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def atomic_write(path, content):
    tmp = f"{path}.tmp.{os.getpid()}"
    try:
        parent = os.path.dirname(path)
        if parent:
            os.makedirs(parent, exist_ok=True)
        with open(tmp, "w", encoding="utf-8") as f:
            f.write(content)
        os.replace(tmp, path)
    except Exception:
        try:
            os.remove(tmp)
        except Exception:
            pass


def rect_contains(rect, x, y, pad=0.0):
    if not rect:
        return False
    rx, ry, rw, rh = rect
    return (rx - pad) <= x <= (rx + rw + pad) and (ry - pad) <= y <= (ry + rh + pad)


class DisplayOverlay:
    def __init__(self, index, geom, dock_bottom, main, page_html, on_js_msg, on_click):
        self.index = index
        self.x = float(geom.x)
        self.y = float(geom.y)
        self.w = float(geom.width)
        self.h = float(geom.height)
        self.dock_bottom = float(dock_bottom)
        self.main = main
        self.ready = False
        self.control = None
        self.stop = None
        self.bypass = None
        self.deck = None

        win = Gtk.Window(type=Gtk.WindowType.POPUP)
        win.set_title("Waldo overlay")
        win.set_decorated(False)
        win.set_app_paintable(True)
        win.set_accept_focus(False)
        win.set_skip_taskbar_hint(True)
        win.set_skip_pager_hint(True)
        win.set_keep_above(True)
        visual = win.get_screen().get_rgba_visual()
        if visual:
            win.set_visual(visual)
        win.move(int(self.x), int(self.y))
        win.set_default_size(int(self.w), int(self.h))
        win.resize(int(self.w), int(self.h))

        ucm = WebKit2.UserContentManager()
        ucm.register_script_message_handler("waldo")
        ucm.connect("script-message-received::waldo", lambda _u, res: on_js_msg(index, res))

        web = WebKit2.WebView.new_with_user_content_manager(ucm)
        settings = web.get_settings()
        settings.set_enable_developer_extras(False)
        settings.set_enable_write_console_messages_to_stdout(False)
        rgba = Gdk.RGBA()
        rgba.red = rgba.green = rgba.blue = rgba.alpha = 0.0
        web.set_background_color(rgba)
        web.set_hexpand(True)
        web.set_vexpand(True)
        web.connect("button-press-event", lambda _w, ev: on_click(index, ev))
        web.connect("context-menu", lambda *_a: True)

        win.add(web)
        win.connect("realize", self._on_realize)

        self.win = win
        self.web = web
        self.ucm = ucm
        self._last_region_sig = None

        web.load_html(page_html, "file:///")
        win.show_all()
        win.move(int(self.x), int(self.y))
        win.resize(int(self.w), int(self.h))
        self.apply_input_rects([])

    def _on_realize(self, w):
        gdk_win = w.get_window()
        if gdk_win:
            try:
                gdk_win.set_override_redirect(True)
            except Exception:
                pass
            gdk_win.input_shape_combine_region(cairo.Region(), 0, 0)
        w.input_shape_combine_region(cairo.Region())

    def apply_input_rects(self, rects):
        sig = tuple((int(r[0]), int(r[1]), int(r[2]), int(r[3])) for r in rects if r and r[2] > 0 and r[3] > 0)
        if sig == self._last_region_sig:
            return
        self._last_region_sig = sig
        reg = cairo.Region()
        for rx, ry, rw, rh in sig:
            reg.union(cairo.RectangleInt(rx, ry, rw, rh))
        try:
            self.win.input_shape_combine_region(reg)
        except Exception:
            pass
        gdk_win = self.win.get_window()
        if gdk_win:
            try:
                gdk_win.input_shape_combine_region(reg, 0, 0)
            except Exception:
                pass

    def ensure_visible(self):
        self.win.show()
        self.win.move(int(self.x), int(self.y))
        self.win.resize(int(self.w), int(self.h))
        gdk_win = self.win.get_window()
        if gdk_win:
            try:
                gdk_win.raise_()
            except Exception:
                pass
        self._last_region_sig = None

    def send(self, msg):
        if not self.ready:
            return
        js = f"waldo.handle({json.dumps(msg)})"
        self.web.evaluate_javascript(js, -1, None, None, None, None, None)


class AskOverlay:
    """Borderless transparent TOPLEVEL window used only while typing a task (`waldo do`)."""

    def __init__(self, geom, dock_bottom, page_html, on_js_msg):
        self.x = float(geom.x)
        self.y = float(geom.y)
        self.w = float(geom.width)
        self.h = float(geom.height)
        self.dock_bottom = float(dock_bottom)
        self.ready = False
        self.deck = None

        win = Gtk.Window(type=Gtk.WindowType.TOPLEVEL)
        win.set_title("Waldo")
        win.set_decorated(False)
        win.set_app_paintable(True)
        win.set_accept_focus(True)
        win.set_skip_taskbar_hint(True)
        win.set_skip_pager_hint(True)
        win.set_keep_above(True)
        win.set_type_hint(Gdk.WindowTypeHint.DIALOG)
        visual = win.get_screen().get_rgba_visual()
        if visual:
            win.set_visual(visual)
        win.move(int(self.x), int(self.y))
        win.set_default_size(int(self.w), int(self.h))
        win.resize(int(self.w), int(self.h))

        ucm = WebKit2.UserContentManager()
        ucm.register_script_message_handler("waldo")
        ucm.connect("script-message-received::waldo", lambda _u, res: on_js_msg(res))

        web = WebKit2.WebView.new_with_user_content_manager(ucm)
        settings = web.get_settings()
        settings.set_enable_developer_extras(False)
        settings.set_enable_write_console_messages_to_stdout(False)
        rgba = Gdk.RGBA()
        rgba.red = rgba.green = rgba.blue = rgba.alpha = 0.0
        web.set_background_color(rgba)
        web.set_hexpand(True)
        web.set_vexpand(True)
        web.connect("context-menu", lambda *_a: True)

        win.add(web)
        self.win = win
        self.web = web
        self.ucm = ucm
        self._last_sig = None

        web.load_html(page_html, "file:///")

    def present(self):
        self.win.show_all()
        self.win.move(int(self.x), int(self.y))
        self.win.resize(int(self.w), int(self.h))
        self.win.present_with_time(Gdk.CURRENT_TIME)
        self.web.grab_focus()
        self.update_input_shape()

    def hide(self):
        self.win.hide()

    def update_input_shape(self):
        if self.deck and self.deck[2] > 0 and self.deck[3] > 0:
            dx, dy, dw, dh = self.deck
            # Include vertical headroom above the bar for the provider/model picker dropdown.
            top = max(0, int(dy - 360))
            rect = (max(0, int(dx - 16)), top, int(dw + 32), int((dy + dh + 16) - top))
        else:
            rect = (int(self.w * 0.15), int(self.h * 0.25), int(self.w * 0.70), int(self.h * 0.75))
        if rect == self._last_sig:
            return
        self._last_sig = rect
        reg = cairo.Region()
        reg.union(cairo.RectangleInt(*rect))
        try:
            self.win.input_shape_combine_region(reg)
        except Exception:
            pass
        gdk_win = self.win.get_window()
        if gdk_win:
            try:
                gdk_win.input_shape_combine_region(reg, 0, 0)
            except Exception:
                pass

    def send(self, msg):
        if not self.ready:
            return
        js = f"waldo.handle({json.dumps(msg)})"
        self.web.evaluate_javascript(js, -1, None, None, None, None, None)


class OverlayApp:
    def __init__(self, args, page_html):
        self.home = args.home or ""
        self.idle_seconds = float(args.idle)
        self.private_overlay = bool(args.private)
        self.ask_mode = bool(args.ask)
        self.say_path = args.say or ""
        self.socket_path = args.socket or ""
        self.force_bypass = True if args.bypass else (False if args.no_bypass else None)
        self.page_html = page_html

        self.displays = []
        self.ask_overlay = None
        self.on = False
        self.driving = False
        self.asking = False
        self.task_running = False
        self.veiled = False
        self.gate_open = False
        self.paused = False
        self.stopped = False
        self.bypassed = False
        self.stopped_at = 0.0
        self.announced = False
        self.last_message = time.monotonic()
        self.said_mtime = None

        self.ask_request = None
        self.pending_run = None
        self.pending_steps = []
        self.last_pick_sig = ""
        self.end_timer = None
        self.follow_timer = None

        self.sock_lock = threading.Lock()
        self.sock_clients = []

    # ---- output channel (stdout + Unix socket clients) ----

    def say(self, line):
        try:
            sys.stdout.write(line + "\n")
            sys.stdout.flush()
        except Exception:
            pass
        payload = (line + "\n").encode("utf-8")
        with self.sock_lock:
            alive = []
            for conn in self.sock_clients:
                try:
                    conn.sendall(payload)
                    alive.append(conn)
                except Exception:
                    try:
                        conn.close()
                    except Exception:
                        pass
            self.sock_clients = alive

    # ---- state switches shared with Waldo ----

    def stop_file(self):
        return os.path.join(self.home, "STOP")

    def pause_file(self):
        return os.path.join(self.home, "PAUSE")

    def bypass_file(self):
        return os.path.join(self.home, "BYPASS")

    def agent_file(self):
        return os.path.join(self.home, "agent")

    def providers_file(self):
        return os.path.join(self.home, "providers.json")

    def stop_in_force(self):
        return bool(self.home) and os.path.exists(self.stop_file())

    def pause_in_force(self):
        return bool(self.home) and os.path.exists(self.pause_file())

    def bypass_in_force(self):
        if self.force_bypass is not None:
            return self.force_bypass
        return bool(self.home) and os.path.exists(self.bypass_file())

    def write_pause(self, reason):
        if not self.home or self.stop_in_force():
            return
        atomic_write(self.pause_file(), f"{iso_now()} {reason}\n")

    def write_stop(self, reason):
        if not self.home:
            return
        atomic_write(self.stop_file(), f"{iso_now()} {reason}\n")
        try:
            os.remove(self.pause_file())
        except Exception:
            pass

    def play(self):
        for p in (self.pause_file(), self.stop_file()):
            try:
                os.remove(p)
            except Exception:
                pass

    def toggle_bypass(self, reason):
        now_on = not self.bypass_in_force()
        self.force_bypass = None
        if not self.home:
            self.force_bypass = now_on
            return
        if now_on:
            atomic_write(self.bypass_file(), f"{iso_now()} {reason}\n")
        else:
            try:
                os.remove(self.bypass_file())
            except Exception:
                pass

    def save_pick(self, agent, model, thinking):
        if not self.home:
            return
        os.makedirs(self.home, exist_ok=True)
        if agent:
            atomic_write(self.agent_file(), agent + "\n")
        target = agent
        if not target:
            try:
                with open(self.agent_file(), "r", encoding="utf-8") as f:
                    target = f.read().strip()
            except Exception:
                target = ""
        if not target or (not model and not thinking):
            return
        root = {}
        try:
            with open(self.providers_file(), "r", encoding="utf-8") as f:
                data = json.load(f)
                if isinstance(data, dict):
                    root = data
        except Exception:
            pass
        entry = root.get(target)
        if not isinstance(entry, dict):
            entry = {}
        if model:
            entry["model"] = model
        if thinking:
            entry["thinking"] = thinking
        root[target] = entry
        atomic_write(self.providers_file(), json.dumps(root, indent=2, sort_keys=True) + "\n")

    def current_pick_sig(self, pick_path):
        a = ""
        if pick_path:
            try:
                with open(pick_path, "r", encoding="utf-8") as f:
                    a = f.read().strip()
            except Exception:
                pass
        p = ""
        if self.home:
            try:
                with open(self.providers_file(), "r", encoding="utf-8") as f:
                    p = f.read()
            except Exception:
                pass
        return f"{a}|{p}"

    # ---- setup & windows ----

    def start(self):
        gdk_disp = Gdk.Display.get_default()
        n_mon = max(1, gdk_disp.get_n_monitors()) if gdk_disp else 1
        primary = gdk_disp.get_primary_monitor() if gdk_disp else None
        monitors = []
        for i in range(n_mon):
            m = gdk_disp.get_monitor(i)
            g = m.get_geometry()
            wa = m.get_workarea()
            dock_bottom = max(0, (g.y + g.height) - (wa.y + wa.height))
            is_main = (m == primary) if primary is not None else (i == 0)
            monitors.append((is_main, g, dock_bottom))
        monitors.sort(key=lambda item: (not item[0], item[1].x, item[1].y))

        if not self.ask_mode:
            for idx, (is_main, g, dock_bottom) in enumerate(monitors):
                d = DisplayOverlay(
                    idx,
                    g,
                    dock_bottom,
                    idx == 0,
                    self.page_html,
                    self._on_display_js_msg,
                    self._on_display_click,
                )
                self.displays.append(d)
        else:
            _, g, dock_bottom = monitors[0]
            self.ask_overlay = AskOverlay(g, dock_bottom, self.page_html, self._on_ask_js_msg)
            self.ask_overlay.present()

        self._primary_geom = monitors[0][1]
        self._primary_dock = monitors[0][2]

        GLib.timeout_add(250, self._tick)

    def _ensure_ask_overlay(self):
        if self.ask_overlay is None:
            self.ask_overlay = AskOverlay(
                self._primary_geom,
                self._primary_dock,
                self.page_html,
                self._on_ask_js_msg,
            )
        return self.ask_overlay

    def _pages_ready(self):
        return bool(self.displays) and all(d.ready for d in self.displays)

    def _forward(self, msg, only=None):
        for i, d in enumerate(self.displays):
            if only is None or only == i:
                d.send(msg)

    def _show_message(self, text=None):
        m = {
            "t": "show",
            "locked": False,
            "controls": True,
            "mode": "drive" if self.driving else "watch",
            "bypass": self.bypass_in_force(),
        }
        if text:
            m["text"] = text
        return m

    def _update_input_shapes(self):
        for d in self.displays:
            if self.on and not self.asking and not self.veiled:
                rects = [r for r in (d.control, d.stop, d.bypass) if r]
                d.apply_input_rects(rects)
            else:
                d.apply_input_rects([])

    def _on_display_click(self, idx, event):
        if not self.on or self.asking or self.veiled or event.button != 1:
            return False
        if idx >= len(self.displays):
            return False
        d = self.displays[idx]
        x, y = float(event.x), float(event.y)
        if rect_contains(d.stop, x, y, pad=2.0):
            self.write_stop("the user pressed stop")
            self.sync("the person", always=True)
            return True
        if rect_contains(d.control, x, y, pad=2.0):
            if self.pause_in_force() or self.stop_in_force():
                self.play()
            else:
                self.write_pause("the user pressed pause")
            self.sync("the person", always=True)
            return True
        if rect_contains(d.bypass, x, y, pad=2.0):
            self.toggle_bypass("the user pressed bypass")
            self.sync("the person", always=True)
            return True
        return False

    def _parse_js_msg(self, js_res):
        try:
            val = js_res.get_js_value()
            raw = val.to_json(0)
            if not raw:
                return None
            obj = json.loads(raw)
            return obj if isinstance(obj, dict) else None
        except Exception:
            return None

    def _on_display_js_msg(self, idx, js_res):
        body = self._parse_js_msg(js_res)
        if not body or idx >= len(self.displays):
            return
        t = body.get("t")
        d = self.displays[idx]
        if t == "ready":
            d.ready = True
            d.send(
                {
                    "t": "screen",
                    "x": d.x,
                    "y": d.y,
                    "w": d.w,
                    "h": d.h,
                    "main": d.main,
                    "dockBottom": d.dock_bottom,
                }
            )
            if self.on:
                d.send(self._show_message(None))
            if idx == 0 and self.pending_run and not self.asking:
                d.send(self.pending_run)
                for s in self.pending_steps:
                    d.send(s)
            if not self.announced and self._pages_ready():
                self.announced = True
                self.say("ready lock=off")
        elif t == "landed":
            seq = body.get("seq")
            if isinstance(seq, (int, float)):
                self.say(f"landed {int(seq)}")
        elif t == "control-rect":
            d.control = (
                (float(body.get("x", 0)), float(body.get("y", 0)), float(body.get("w", 0)), float(body.get("h", 0)))
                if body.get("shown") is True
                else None
            )
            st = body.get("stop") if isinstance(body.get("stop"), dict) else {}
            d.stop = (
                (float(st.get("x", 0)), float(st.get("y", 0)), float(st.get("w", 0)), float(st.get("h", 0)))
                if st.get("shown") is True
                else None
            )
            bp = body.get("bypass") if isinstance(body.get("bypass"), dict) else {}
            d.bypass = (
                (float(bp.get("x", 0)), float(bp.get("y", 0)), float(bp.get("w", 0)), float(bp.get("h", 0)))
                if bp.get("shown") is True
                else None
            )
            self._update_input_shapes()
        elif t == "bypass":
            self.toggle_bypass("the user toggled bypass in the bar")
            self.sync("the person", always=True)

    def _on_ask_js_msg(self, js_res):
        body = self._parse_js_msg(js_res)
        if not body or not self.ask_overlay:
            return
        t = body.get("t")
        if t == "ready":
            self.ask_overlay.ready = True
            self.ask_overlay.send(
                {
                    "t": "screen",
                    "x": self.ask_overlay.x,
                    "y": self.ask_overlay.y,
                    "w": self.ask_overlay.w,
                    "h": self.ask_overlay.h,
                    "main": True,
                    "dockBottom": self.ask_overlay.dock_bottom,
                }
            )
            if self.asking and self.ask_request:
                self._deliver_ask()
        elif t == "control-rect":
            dk = body.get("deck") if isinstance(body.get("deck"), dict) else None
            if dk and float(dk.get("w", 0)) > 0 and float(dk.get("h", 0)) > 0:
                self.ask_overlay.deck = (
                    float(dk.get("x", 0)),
                    float(dk.get("y", 0)),
                    float(dk.get("w", 0)),
                    float(dk.get("h", 0)),
                )
                self.ask_overlay.update_input_shape()
        elif t == "bypass":
            self.toggle_bypass("the user toggled bypass in the bar")
            self.sync("the person", always=True)
        elif t == "pick":
            agent = body.get("agent")
            model = body.get("model")
            thinking = body.get("thinking")
            self.save_pick(agent, model, thinking)
            if isinstance(self.ask_request, dict):
                if agent:
                    self.ask_request["agent"] = agent
                providers = self.ask_request.get("providers")
                if isinstance(providers, list) and agent:
                    for item in providers:
                        if isinstance(item, dict) and item.get("id") == agent:
                            if model:
                                item["model"] = model
                            if body.get("modelShort"):
                                item["modelShort"] = body["modelShort"]
                            if thinking:
                                item["thinking"] = thinking
                self.last_pick_sig = self.current_pick_sig(self.ask_request.get("pick", ""))
        elif t == "submit":
            text = str(body.get("text") or "").replace("\n", " ").strip()
            if self.ask_mode:
                self.say(f"task {text}")
                Gtk.main_quit()
                return
            self.asking = False
            self.task_running = True
            self.ask_request = None
            self._stop_follow_pick()
            self.ask_overlay.hide()
            self.begin(None, drive=True)
            self.say(f"task {text}")
        elif t == "cancel":
            self.say("cancel")
            if self.ask_mode:
                Gtk.main_quit()
                return
            self.ask_overlay.hide()
            self.end()

    def _deliver_ask(self):
        if not self.ask_request:
            return
        ao = self._ensure_ask_overlay()
        ao.present()
        if not ao.ready:
            return
        req = dict(self.ask_request)
        b = self.bypass_in_force()
        self.bypassed = b
        req["bypass"] = b
        req["maxHeight"] = int(max(240, (ao.h - ao.dock_bottom) * 0.62))
        ao.send(req)
        self._start_follow_pick()

    def _stop_follow_pick(self):
        if self.follow_timer is not None:
            GLib.source_remove(self.follow_timer)
            self.follow_timer = None

    def _start_follow_pick(self):
        self._stop_follow_pick()
        if not self.ask_request:
            return
        pick_path = self.ask_request.get("pick") or ""
        self.last_pick_sig = self.current_pick_sig(pick_path)

        def poll():
            if not self.asking or not self.ask_overlay:
                self.follow_timer = None
                return False
            sig = self.current_pick_sig(pick_path)
            if sig != self.last_pick_sig:
                self.last_pick_sig = sig
                agent_id = ""
                if pick_path:
                    try:
                        with open(pick_path, "r", encoding="utf-8") as f:
                            agent_id = f.read().strip()
                    except Exception:
                        pass
                prefs = {}
                if self.home:
                    try:
                        with open(self.providers_file(), "r", encoding="utf-8") as f:
                            data = json.load(f)
                            if isinstance(data, dict):
                                prefs = data
                    except Exception:
                        pass
                self.ask_overlay.send({"t": "picked", "agent": agent_id, "prefs": prefs})
            return True

        self.follow_timer = GLib.timeout_add(400, poll)

    # ---- incoming protocol commands ----

    def handle_line(self, line):
        line = line.strip()
        if not line:
            return False
        try:
            msg = json.loads(line)
        except Exception:
            return False
        if not isinstance(msg, dict):
            return False
        t = msg.get("t")
        if not isinstance(t, str):
            return False
        self.last_message = time.monotonic()

        if t == "ask":
            self._cancel_end_timer()
            self.asking = True
            self.task_running = False
            self.pending_run = None
            self.pending_steps.clear()
            self.on = False
            self.driving = False
            self.gate_open = False
            for d in self.displays:
                d.send({"t": "end"})
                d.win.hide()
            self._update_input_shapes()
            self.ask_request = msg
            self._deliver_ask()
        elif t == "run":
            self.asking = False
            self.task_running = True
            self.ask_request = None
            self._stop_follow_pick()
            if self.ask_overlay:
                self.ask_overlay.hide()
            self.pending_run = msg
            self.pending_steps.clear()
            self.begin(None, drive=True)
            if self.displays and self.displays[0].ready:
                self.displays[0].send(msg)
        elif t == "step":
            if len(self.pending_steps) < 60:
                self.pending_steps.append(msg)
            if self.on and self.displays and self.displays[0].ready:
                self.displays[0].send(msg)
        elif t == "act":
            self.begin(msg.get("text"), drive=True)
            self._forward(msg)
        elif t == "show":
            self.begin(msg.get("text"), drive=True)
        elif t == "waiting":
            if not self.on:
                self.begin(None, drive=False)
            self.sync(None)
        elif t == "touch":
            if msg.get("tool") == "see" and not self.on and not self.stop_in_force():
                self.begin(None, drive=False)
            if self.on:
                self._forward(msg)
        elif t in ("result", "idle"):
            if self.on:
                self._forward(msg)
        elif t == "shutter":
            if self.on:
                self._forward(msg)
        elif t == "veil":
            hide = bool(msg.get("on"))
            self.veiled = hide
            if hide:
                for d in self.displays:
                    d.win.hide()
                self._update_input_shapes()
                disp = Gdk.Display.get_default()
                if disp:
                    disp.flush()
                GLib.timeout_add(70, lambda: (self.say("veiled"), False)[1])
            else:
                if self.on and not self.asking:
                    for d in self.displays:
                        d.ensure_visible()
                self._update_input_shapes()
                disp = Gdk.Display.get_default()
                if disp:
                    disp.flush()
                self.say("unveiled")
        elif t == "gate":
            self.gate_open = bool(msg.get("on"))
            if self.on:
                self._forward(msg)
            self.say("gate on" if self.gate_open else "gate off")
        elif t == "capture":
            cid = int(msg.get("id") or 0)
            self.say(f"captured {cid} error linux uses veil")
        elif t == "end":
            self.end()
        return False

    def _cancel_end_timer(self):
        if self.end_timer is not None:
            GLib.source_remove(self.end_timer)
            self.end_timer = None

    def begin(self, text, drive):
        self._cancel_end_timer()
        self.asking = False
        self._stop_follow_pick()
        if self.ask_overlay:
            self.ask_overlay.hide()
        if drive:
            self.driving = True
        if not self.on:
            self.on = True
            if not self.veiled:
                for d in self.displays:
                    d.ensure_visible()
        self._forward(self._show_message(text))
        self.sync(None, always=True)
        self._update_input_shapes()

    def sync(self, who, always=False):
        p = self.pause_in_force()
        h = self.stop_in_force()
        b = self.bypass_in_force()
        changed = (p != self.paused) or (h != self.stopped) or (b != self.bypassed)
        if h and not self.stopped:
            self.stopped_at = time.monotonic()
        if who:
            if h != self.stopped or p != self.paused:
                if h and not self.stopped:
                    self.say(f"stopped {who}")
                elif p and not self.paused:
                    self.say(f"paused {who}")
                else:
                    self.say(f"played {who}")
            if b != self.bypassed:
                self.say(f"bypassed {'on' if b else 'off'} {who}")
        self.paused = p
        self.stopped = h
        self.bypassed = b
        if not (changed or always):
            return
        state_msg = {"t": "state", "paused": p, "stopped": h, "bypass": b}
        if self.on:
            self._forward(state_msg)
        if self.asking and self.ask_overlay:
            self.ask_overlay.send(state_msg)

    def end(self):
        self._cancel_end_timer()
        self._stop_follow_pick()
        was_shown = self.on or self.asking
        self.asking = False
        self.task_running = False
        self.pending_run = None
        self.pending_steps.clear()
        self.on = False
        self.driving = False
        self.gate_open = False
        self.veiled = False
        self._update_input_shapes()
        if self.ask_overlay:
            self.ask_overlay.hide()
        if not was_shown:
            return
        self.say("ended held=0")
        self._forward({"t": "end"})

        def hide_later():
            self.end_timer = None
            if not self.on and not self.asking:
                for d in self.displays:
                    d.win.hide()
            return False

        self.end_timer = GLib.timeout_add(500, hide_later)

    def _hear(self):
        if not self.say_path:
            return
        try:
            st = os.stat(self.say_path)
        except Exception:
            return
        if st.st_mtime_ns == self.said_mtime:
            return
        self.said_mtime = st.st_mtime_ns
        try:
            with open(self.say_path, "r", encoding="utf-8") as f:
                msg = json.load(f)
            text = msg.get("text") if isinstance(msg, dict) else None
            if isinstance(text, str) and text:
                self._forward({"t": "say", "text": text})
        except Exception:
            pass

    def _tick(self):
        if os.getppid() == 1:
            self._cleanup_socket()
            os._exit(0)
        if self.asking:
            self.sync("elsewhere")
        if not self.on:
            return True
        self.sync("elsewhere")
        self._hear()
        if self.paused:
            return True
        if self.stopped:
            if (time.monotonic() - self.stopped_at) > 60.0:
                self.end()
            return True
        if self.task_running:
            return True
        if not self.gate_open and (time.monotonic() - self.last_message) > self.idle_seconds:
            self.end()
        return True

    def focus_signal(self):
        if self.asking and self.ask_overlay:
            self.ask_overlay.present()
            self.ask_overlay.send({"t": "focus"})
        elif self.on and not self.veiled:
            for d in self.displays:
                d.ensure_visible()
        return False

    # ---- Unix domain socket & stdin readers ----

    def _cleanup_socket(self):
        if self.socket_path:
            try:
                os.unlink(self.socket_path)
            except Exception:
                pass

    def start_socket_server(self):
        if not self.socket_path:
            return
        self._cleanup_socket()
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            srv.bind(self.socket_path)
            srv.listen(8)
        except Exception:
            try:
                srv.close()
            except Exception:
                pass
            return

        def client_loop(conn):
            buf = b""
            try:
                while True:
                    chunk = conn.recv(4096)
                    if not chunk:
                        break
                    buf += chunk
                    while b"\n" in buf:
                        raw, buf = buf.split(b"\n", 1)
                        line = raw.decode("utf-8", errors="ignore")
                        GLib.idle_add(self.handle_line, line)
            except Exception:
                pass
            finally:
                with self.sock_lock:
                    self.sock_clients = [c for c in self.sock_clients if c is not conn]
                try:
                    conn.close()
                except Exception:
                    pass

        def accept_loop():
            while True:
                try:
                    conn, _ = srv.accept()
                except Exception:
                    break
                with self.sock_lock:
                    self.sock_clients.append(conn)
                    if self.announced:
                        try:
                            conn.sendall(b"ready lock=off\n")
                        except Exception:
                            pass
                threading.Thread(target=client_loop, args=(conn,), daemon=True).start()

        threading.Thread(target=accept_loop, daemon=True).start()

    def start_stdin_reader(self):
        def reader():
            for line in sys.stdin:
                GLib.idle_add(self.handle_line, line)
            if not self.ask_mode:
                def finish():
                    self._cleanup_socket()
                    self.end()
                    GLib.timeout_add(550, lambda: (Gtk.main_quit(), False)[1])
                    return False

                GLib.idle_add(finish)

        threading.Thread(target=reader, daemon=True).start()


def parse_args():
    p = argparse.ArgumentParser(add_help=False)
    p.add_argument("--home", default="")
    p.add_argument("--idle", type=float, default=15.0)
    p.add_argument("--page", default="")
    p.add_argument("--no-lock", action="store_true")
    p.add_argument("--private", action="store_true")
    p.add_argument("--bypass", action="store_true")
    p.add_argument("--no-bypass", action="store_true")
    p.add_argument("--ask", action="store_true")
    p.add_argument("--say", default="")
    p.add_argument("--socket", default="")
    p.add_argument("--selftest", action="store_true")
    args, _ = p.parse_known_args()
    return args


def main():
    signal.signal(signal.SIGPIPE, signal.SIG_IGN)
    args = parse_args()
    page_path = args.page or os.path.join(os.path.dirname(os.path.abspath(__file__)), "overlay.html")

    if args.selftest:
        if not os.path.isfile(page_path):
            print(f"selftest failed: missing {page_path}", flush=True)
            return 1
        with open(page_path, "r", encoding="utf-8") as f:
            html = f.read()
        if "WaldoMotion" not in html or "window.waldo" not in html:
            print("selftest failed: invalid overlay.html", flush=True)
            return 1
        print("selftest ok", flush=True)
        return 0

    with open(page_path, "r", encoding="utf-8") as f:
        page_html = f.read()

    app = OverlayApp(args, page_html)
    signal.signal(signal.SIGUSR2, lambda *_: GLib.idle_add(app.focus_signal))
    app.start()
    app.start_socket_server()
    app.start_stdin_reader()
    try:
        Gtk.main()
    finally:
        app._cleanup_socket()
    return 0


if __name__ == "__main__":
    sys.exit(main())
