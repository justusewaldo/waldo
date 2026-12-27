#!/usr/bin/env python3
"""Persistent Linux desktop bridge for waldo-runtime.

Reads one JSON request per line from stdin and writes one JSON reply per line
to stdout. Uses official Linux desktop APIs:
  - AT-SPI2 (gi.repository.Atspi) for accessibility tree reads & actions
  - XDG Desktop Portal Screenshot (org.freedesktop.portal.Screenshot)
  - GNOME Mutter DisplayConfig (org.gnome.Mutter.DisplayConfig) for monitors
  - GLib/Gio AppInfo for launching installed Linux applications
"""
import hashlib
import json
import os
import signal
import subprocess
import sys
import time
import urllib.parse

import gi

gi.require_version("Atspi", "2.0")
gi.require_version("Gio", "2.0")
from gi.repository import Atspi, Gio, GLib
from PIL import Image

try:
    import numpy as np
except Exception:
    np = None

IGNORED_APPS = {
    "gnome-shell",
    "update-notifier",
    "ibus-extension-gtk3",
    "evolution-alarm-notify",
    "power-mode-tray",
    "xdg-desktop-portal-gtk",
    "xdg-desktop-portal-gnome",
    "mutter-x11-frames",
    "gsd-media-keys",
    "gsd-power",
    "gsd-color",
    "gsd-screensaver-proxy",
    "sunshine",
    "muse",
    "waldo-overlay",
    "waldo-gate",
    "waldo-ask",
}

ROLE_MAP = {
    "push button": "button",
    "button": "button",
    "toggle button": "toggle",
    "link": "link",
    "check box": "checkbox",
    "check menu item": "checkbox",
    "radio button": "radio",
    "radio menu item": "radio",
    "combo box": "combobox",
    "menu button": "menubutton",
    "menu item": "menuitem",
    "menu": "menu",
    "menu bar": "menu",
    "page tab": "tab",
    "entry": "textfield",
    "text": "textarea",
    "password text": "securefield",
    "search box": "searchfield",
    "spin button": "stepper",
    "slider": "slider",
    "table row": "row",
    "table cell": "cell",
    "list item": "row",
    "tree item": "row",
    "label": "text",
    "static": "text",
    "paragraph": "text",
    "heading": "heading",
    "image": "image",
    "icon": "image",
    "document web": "webarea",
    "progress bar": "progress",
    "switch": "switch",
}

LEAF_ROLES = {
    "button",
    "toggle",
    "link",
    "checkbox",
    "radio",
    "textfield",
    "textarea",
    "securefield",
    "searchfield",
    "slider",
    "stepper",
    "switch",
}

CONTAINER_ROLES = {
    "combobox",
    "menubutton",
    "menuitem",
    "tab",
    "row",
    "cell",
}

INFO_ROLES = {
    "text",
    "heading",
    "image",
    "webarea",
    "progress",
}

CONTROL_ROLES = LEAF_ROLES | CONTAINER_ROLES | {"menu"}


def clean_text(s, limit=160):
    if not s:
        return ""
    out = []
    last_space = True
    for ch in s:
        o = ord(ch)
        if (0x200B <= o <= 0x200F) or (0x202A <= o <= 0x202E) or (0x2066 <= o <= 0x2069) or o == 0xFEFF:
            continue
        if (0xE000 <= o <= 0xF8FF) or (0xF0000 <= o <= 0xFFFFD) or (0x100000 <= o <= 0x10FFFD) or o == 0xFFFC:
            continue
        if ch.isspace() or o < 32:
            if last_space:
                continue
            out.append(" ")
            last_space = True
        else:
            out.append(ch)
            last_space = False
        if len(out) >= limit:
            out.append("…")
            break
    return "".join(out).strip()


class DesktopBridge:
    def __init__(self):
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        self.handles = {}
        self.next_hid = 1
        self.seq = 0
        self.desktop_index = self._build_desktop_index()
        self.last_shot_edges = None
        self.win_origins = {}

    def _build_desktop_index(self):
        by_exec = {}
        by_id = {}
        all_apps = []
        try:
            for info in Gio.AppInfo.get_all():
                app_id = info.get_id() or ""
                name = info.get_name() or ""
                exe = info.get_executable() or ""
                base = os.path.basename(exe).lower() if exe else ""
                rec = {"id": app_id, "name": name, "exe": exe, "base": base, "info": info}
                all_apps.append(rec)
                if base and base not in by_exec:
                    by_exec[base] = rec
                if app_id:
                    short_id = app_id[:-8] if app_id.endswith(".desktop") else app_id
                    by_id[short_id.lower()] = rec
                    by_id[app_id.lower()] = rec
        except Exception:
            pass
        return {"by_exec": by_exec, "by_id": by_id, "all": all_apps}

    def _friendly_app(self, raw_name, pid):
        low = (raw_name or "").strip().lower()
        comm = ""
        if pid and pid > 0:
            try:
                with open(f"/proc/{pid}/comm", "r", encoding="utf-8", errors="ignore") as f:
                    comm = f.read().strip().lower()
            except Exception:
                pass
        for candidate in (low, comm):
            if candidate in self.desktop_index["by_exec"]:
                rec = self.desktop_index["by_exec"][candidate]
                return rec["name"] or raw_name, rec["id"].removesuffix(".desktop") or raw_name
            if candidate in self.desktop_index["by_id"]:
                rec = self.desktop_index["by_id"][candidate]
                return rec["name"] or raw_name, rec["id"].removesuffix(".desktop") or raw_name
        # Match partial desktop id suffix e.g. gnome-text-editor -> org.gnome.TextEditor
        for rec in self.desktop_index["all"]:
            if low and rec["base"] == low:
                return rec["name"] or raw_name, rec["id"].removesuffix(".desktop") or raw_name
        return raw_name or comm or "unknown", raw_name or comm or "unknown"

    def _alloc_handle(self, el, pid, app_name):
        hid = self.next_hid
        self.next_hid += 1
        self.handles[hid] = (el, pid, app_name)
        return hid

    def _get_displays(self):
        displays = []
        try:
            res = self.bus.call_sync(
                "org.gnome.Mutter.DisplayConfig",
                "/org/gnome/Mutter/DisplayConfig",
                "org.gnome.Mutter.DisplayConfig",
                "GetCurrentState",
                None,
                None,
                Gio.DBusCallFlags.NONE,
                2000,
                None,
            )
            _serial, monitors, logical_monitors, _props = res.unpack()
            modes_by_conn = {}
            for mon in monitors:
                spec, modes, _mprops = mon
                conn = spec[0]
                for mode in modes:
                    _mid, w, h, _hz, _pref_scale, _scales, flags = mode
                    if flags.get("is-current"):
                        modes_by_conn[conn] = (w, h)
                        break
            for lm in logical_monitors:
                x, y, scale, transform, primary, mon_list, _lprops = lm
                if not mon_list:
                    continue
                conn = mon_list[0][0]
                pw, ph = modes_by_conn.get(conn, (1920, 1080))
                if transform in (1, 3, 5, 7):
                    pw, ph = ph, pw
                sc = float(scale) if scale and scale > 0 else 1.0
                lw = round(pw / sc)
                lh = round(ph / sc)
                displays.append(
                    {
                        "name": conn,
                        "primary": bool(primary),
                        "x": float(x),
                        "y": float(y),
                        "w": float(lw),
                        "h": float(lh),
                        "native": sc,
                        "phys_w": int(pw),
                        "phys_h": int(ph),
                    }
                )
        except Exception:
            pass
        if not displays:
            displays.append(
                {
                    "name": "default",
                    "primary": True,
                    "x": 0.0,
                    "y": 0.0,
                    "w": 1920.0,
                    "h": 1080.0,
                    "native": 1.0,
                    "phys_w": 1920,
                    "phys_h": 1080,
                }
            )
        displays.sort(key=lambda d: (not d["primary"], d["x"], d["y"]))
        for idx, d in enumerate(displays, start=1):
            d["index"] = idx
        return displays

    def _capture_portal_png(self):
        self.seq += 1
        token = f"waldo_{os.getpid()}_{self.seq}"
        sender = self.bus.get_unique_name().lstrip(":").replace(".", "_")
        req_path = f"/org/freedesktop/portal/desktop/request/{sender}/{token}"
        loop = GLib.MainLoop()
        result = {}

        def on_resp(_conn, _sender, _obj, _iface, _sig, params):
            code, data = params.unpack()
            result["code"] = code
            result["data"] = data
            loop.quit()

        sub = self.bus.signal_subscribe(
            "org.freedesktop.portal.Desktop",
            "org.freedesktop.portal.Request",
            "Response",
            req_path,
            None,
            Gio.DBusSignalFlags.NO_MATCH_RULE,
            on_resp,
        )
        tid = GLib.timeout_add(6000, lambda: (result.__setitem__("timeout", True), loop.quit(), False)[-1])
        try:
            opts = {
                "handle_token": GLib.Variant("s", token),
                "interactive": GLib.Variant("b", False),
                "modal": GLib.Variant("b", False),
            }
            self.bus.call_sync(
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Screenshot",
                "Screenshot",
                GLib.Variant("(sa{sv})", ("", opts)),
                None,
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            )
            loop.run()
        finally:
            GLib.source_remove(tid)
            self.bus.signal_unsubscribe(sub)

        if result.get("timeout"):
            raise RuntimeError("XDG Desktop Portal screenshot timed out")
        if result.get("code") != 0:
            raise RuntimeError(f"XDG Desktop Portal screenshot refused (code {result.get('code')})")
        uri = result.get("data", {}).get("uri", "")
        if not uri:
            raise RuntimeError("XDG Desktop Portal returned no screenshot URI")
        return urllib.parse.unquote(urllib.parse.urlparse(uri).path)

    def _cache_shot_edges(self, img):
        if np is None:
            return
        try:
            displays = self._get_displays()
            min_x = min(d["x"] for d in displays)
            min_y = min(d["y"] for d in displays)
            max_x = max(d["x"] + d["w"] for d in displays)
            max_y = max(d["y"] + d["h"] for d in displays)
            disp_w = max(64, int(round(max_x - min_x)))
            disp_h = max(64, int(round(max_y - min_y)))
            gray = img.convert("L")

            ds = 4
            cw, ch = max(16, disp_w // ds), max(16, disp_h // ds)
            small = np.asarray(gray.resize((cw, ch), Image.Resampling.BILINEAR), dtype=np.float32)
            gx = np.zeros_like(small)
            gx[:, :-1] = np.minimum(np.abs(small[:, 1:] - small[:, :-1]), 40.0)
            gy = np.zeros_like(small)
            gy[:-1, :] = np.minimum(np.abs(small[1:, :] - small[:-1, :]), 40.0)
            gx -= gx.mean()
            gy -= gy.mean()
            fgx = np.fft.rfft2(gx)
            fgy = np.fft.rfft2(gy)

            ds2 = 2
            cw2, ch2 = max(32, disp_w // ds2), max(32, disp_h // ds2)
            med = np.asarray(gray.resize((cw2, ch2), Image.Resampling.BILINEAR), dtype=np.float32)
            gx2 = np.zeros_like(med)
            gx2[:, :-1] = np.minimum(np.abs(med[:, 1:] - med[:, :-1]), 40.0)
            gy2 = np.zeros_like(med)
            gy2[:-1, :] = np.minimum(np.abs(med[1:, :] - med[:-1, :]), 40.0)
            gx2 -= gx2.mean()
            gy2 -= gy2.mean()

            self.last_shot_edges = {
                "ts": time.monotonic(),
                "min_x": float(min_x),
                "min_y": float(min_y),
                "disp_w": disp_w,
                "disp_h": disp_h,
                "ds": ds,
                "cw": cw,
                "ch": ch,
                "fgx": fgx,
                "fgy": fgy,
                "ds2": ds2,
                "cw2": cw2,
                "ch2": ch2,
                "gx2": gx2,
                "gy2": gy2,
            }
        except Exception:
            pass

    def _locate_wayland_window(self, ww, wh, widget_rects):
        """Localize a native Wayland window's global (x, y) using FFT edge correlation
        against the last cached screenshot using its known size and AT-SPI WINDOW widget rects.
        """
        cache = self.last_shot_edges
        if np is None or not cache or (time.monotonic() - cache["ts"]) > 30.0:
            return None
        if ww < 32 or wh < 32:
            return None
        try:
            ds = cache["ds"]
            cw, ch = cache["cw"], cache["ch"]
            tw = max(4, min(cw, int(round(ww / ds))))
            th = max(4, min(ch, int(round(wh / ds))))
            tx = np.zeros((ch, cw), dtype=np.float32)
            ty = np.zeros((ch, cw), dtype=np.float32)

            tx[0:th, 0] += 3.0
            tx[0:th, tw - 1] += 3.0
            ty[0, 0:tw] += 3.0
            ty[th - 1, 0:tw] += 3.0

            for rx, ry, rw, rh, actionable in widget_rects[:120]:
                if rw < 6 or rh < 6:
                    continue
                x0 = max(0, min(tw - 1, int(round(rx / ds))))
                y0 = max(0, min(th - 1, int(round(ry / ds))))
                x1 = max(x0 + 1, min(tw - 1, int(round((rx + rw) / ds))))
                y1 = max(y0 + 1, min(th - 1, int(round((ry + rh) / ds))))
                wgt = 1.6 if actionable else 0.5
                tx[y0:y1, x0] += wgt
                tx[y0:y1, x1] += wgt
                ty[y0, x0:x1] += wgt
                ty[y1, x0:x1] += wgt

            score = np.fft.irfft2(cache["fgx"] * np.conj(np.fft.rfft2(tx)), s=(ch, cw))
            score += np.fft.irfft2(cache["fgy"] * np.conj(np.fft.rfft2(ty)), s=(ch, cw))
            valid_h = max(1, ch - th + 1)
            valid_w = max(1, cw - tw + 1)
            valid = score[:valid_h, :valid_w]
            by_c, bx_c = np.unravel_index(np.argmax(valid), valid.shape)
            wx = int(bx_c) * ds
            wy = int(by_c) * ds

            # Fine ±6 logical px refinement at ds2=2 (~0.5ms)
            ds2 = cache["ds2"]
            cw2, ch2 = cache["cw2"], cache["ch2"]
            tw2 = max(4, min(cw2, int(round(ww / ds2))))
            th2 = max(4, min(ch2, int(round(wh / ds2))))
            tx2 = np.zeros((th2, tw2), dtype=np.float32)
            ty2 = np.zeros((th2, tw2), dtype=np.float32)
            tx2[:, 0] += 3.0
            tx2[:, tw2 - 1] += 3.0
            ty2[0, :] += 3.0
            ty2[th2 - 1, :] += 3.0
            for rx, ry, rw, rh, actionable in widget_rects[:120]:
                if rw < 6 or rh < 6:
                    continue
                x0 = max(0, min(tw2 - 1, int(round(rx / ds2))))
                y0 = max(0, min(th2 - 1, int(round(ry / ds2))))
                x1 = max(x0 + 1, min(tw2 - 1, int(round((rx + rw) / ds2))))
                y1 = max(y0 + 1, min(th2 - 1, int(round((ry + rh) / ds2))))
                wgt = 1.6 if actionable else 0.5
                tx2[y0:y1, x0] += wgt
                tx2[y0:y1, x1] += wgt
                ty2[y0, x0:x1] += wgt
                ty2[y1, x0:x1] += wgt

            vy, vx = np.nonzero(tx2)
            vw = tx2[vy, vx]
            hy, hx = np.nonzero(ty2)
            hw = ty2[hy, hx]

            gx2, gy2 = cache["gx2"], cache["gy2"]
            cx2 = wx // ds2
            cy2 = wy // ds2
            max_bx2 = max(0, cw2 - tw2)
            max_by2 = max(0, ch2 - th2)
            best_s = -1e30
            best_bx2, best_by2 = max(0, min(max_bx2, cx2)), max(0, min(max_by2, cy2))
            for dy in range(-3, 4):
                ny = cy2 + dy
                if ny < 0 or ny > max_by2:
                    continue
                for dx in range(-3, 4):
                    nx = cx2 + dx
                    if nx < 0 or nx > max_bx2:
                        continue
                    s = float(np.dot(gx2[ny + vy, nx + vx], vw) + np.dot(gy2[ny + hy, nx + hx], hw))
                    if s > best_s:
                        best_s = s
                        best_bx2, best_by2 = nx, ny

            return (cache["min_x"] + best_bx2 * ds2, cache["min_y"] + best_by2 * ds2)
        except Exception:
            return None

    def handle_screenshot(self, req):
        out_path = req["path"]
        w = int(req["w"])
        h = int(req["h"])
        crop = req.get("crop")  # [x, y, cw, ch] in physical screenshot pixels, optional
        png_path = self._capture_portal_png()
        try:
            with Image.open(png_path) as img:
                pw, ph = img.size
                if not crop:
                    self._cache_shot_edges(img)
                if crop and len(crop) == 4:
                    cx, cy, cw, ch = [int(round(v)) for v in crop]
                    x1 = max(0, min(pw - 1, cx))
                    y1 = max(0, min(ph - 1, cy))
                    x2 = max(x1 + 1, min(pw, cx + cw))
                    y2 = max(y1 + 1, min(ph, cy + ch))
                    img = img.crop((x1, y1, x2, y2))
                img = img.convert("RGB")
                if w > 0 and h > 0 and img.size != (w, h):
                    img = img.resize((w, h), Image.Resampling.LANCZOS)
                img.save(out_path, format="JPEG", quality=70)
                return {"ok": True, "w": img.size[0], "h": img.size[1], "src_w": pw, "src_h": ph}
        finally:
            try:
                os.remove(png_path)
            except Exception:
                pass

    def _iter_apps(self):
        desktop = Atspi.get_desktop(0)
        out = []
        for i in range(desktop.get_child_count()):
            app = desktop.get_child_at_index(i)
            if not app:
                continue
            raw = app.get_name() or ""
            try:
                pid = int(app.get_process_id())
            except Exception:
                pid = 0
            friendly, bundle = self._friendly_app(raw, pid)
            wins = []
            has_active = False
            wc = app.get_child_count()
            for j in range(wc):
                win = app.get_child_at_index(j)
                if not win:
                    continue
                try:
                    st = win.get_state_set()
                    active = bool(st.contains(Atspi.StateType.ACTIVE))
                    showing = bool(st.contains(Atspi.StateType.SHOWING))
                    ext = win.get_extents(Atspi.CoordType.SCREEN)
                    title = clean_text(win.get_name() or "", 120)
                except Exception:
                    continue
                if ext.width <= 0 and ext.height <= 0 and not title:
                    continue
                if active:
                    has_active = True
                wins.append(
                    {
                        "obj": win,
                        "title": title,
                        "active": active,
                        "showing": showing,
                        "x": float(ext.x),
                        "y": float(ext.y),
                        "w": float(ext.width),
                        "h": float(ext.height),
                    }
                )
            out.append(
                {
                    "obj": app,
                    "raw": raw,
                    "name": friendly,
                    "bundle": bundle,
                    "pid": pid,
                    "active": has_active,
                    "ignored": raw.lower() in IGNORED_APPS,
                    "windows": wins,
                }
            )
        return out

    def handle_apps(self, _req):
        apps = self._iter_apps()
        items = []
        front = None
        for a in apps:
            if a["ignored"] and not a["active"]:
                continue
            if not a["windows"]:
                continue
            entry = {
                "pid": a["pid"],
                "name": a["name"],
                "raw": a["raw"],
                "bundle": a["bundle"],
                "active": a["active"],
                "windows": [
                    {
                        "title": w["title"],
                        "active": w["active"],
                        "x": w["x"],
                        "y": w["y"],
                        "w": w["w"],
                        "h": w["h"],
                    }
                    for w in a["windows"]
                ],
            }
            items.append(entry)
            if a["active"] and front is None:
                front = entry
        return {"ok": True, "apps": items, "front": front}

    def _find_app_obj(self, query=None, pid=None):
        apps = self._iter_apps()
        if pid is not None:
            for a in apps:
                if a["pid"] == pid:
                    return a
        if query:
            q = query.strip().lower()
            # Exact match on bundle, name, or raw name first
            for key in ("bundle", "name", "raw"):
                exact = [a for a in apps if a[key].lower() == q and (a["windows"] or not a["ignored"])]
                if exact:
                    return exact[0]
            # Partial match on name, raw, bundle, or window title
            part = [
                a
                for a in apps
                if not a["ignored"]
                and a["windows"]
                and (
                    q in a["name"].lower()
                    or q in a["raw"].lower()
                    or q in a["bundle"].lower()
                    or any(q in w["title"].lower() for w in a["windows"])
                )
            ]
            if part:
                return part[0]
            return None
        # Default: active regular app, else first regular app with a window
        for a in apps:
            if a["active"] and not a["ignored"] and a["windows"]:
                return a
        for a in apps:
            if not a["ignored"] and a["windows"]:
                return a
        return None

    def _role_short(self, el, raw_role):
        low = (raw_role or "").lower()
        name_low = (el.get_name() or "").lower()
        if low in ("entry", "text") and "search" in name_low:
            return "searchfield"
        return ROLE_MAP.get(low, "other")

    def _actions_of(self, el):
        acts = []
        try:
            ai = el.get_action_iface()
            if ai:
                n = Atspi.Action.get_n_actions(ai)
                for k in range(min(n, 24)):
                    nm = Atspi.Action.get_action_name(ai, k)
                    if nm:
                        acts.append(nm)
        except Exception:
            pass
        return acts

    def _label_of(self, el, raw_role):
        name = clean_text(el.get_name() or "", 160)
        if name:
            return name
        try:
            desc = clean_text(el.get_description() or "", 160)
            if desc:
                return desc
        except Exception:
            pass
        try:
            for rel in el.get_relation_set() or []:
                if rel.get_relation_type() == Atspi.RelationType.LABELLED_BY:
                    for i in range(rel.get_n_targets()):
                        t = rel.get_target(i)
                        if t:
                            tn = clean_text(t.get_name() or "", 160)
                            if tn:
                                return tn
        except Exception:
            pass
        if raw_role in ("label", "static", "paragraph", "heading"):
            try:
                ti = el.get_text_iface()
                if ti:
                    cc = Atspi.Text.get_character_count(ti)
                    if cc > 0:
                        return clean_text(Atspi.Text.get_text(ti, 0, min(cc, 160)), 160)
            except Exception:
                pass
        return ""

    def _value_of(self, el, short_role):
        if short_role in ("text", "heading", "webarea"):
            return None
        if short_role == "securefield":
            try:
                ti = el.get_text_iface()
                if ti:
                    cc = Atspi.Text.get_character_count(ti)
                    if cc > 0:
                        return "*" * min(cc, 16)
            except Exception:
                pass
            return None
        try:
            ti = el.get_text_iface()
            if ti:
                cc = Atspi.Text.get_character_count(ti)
                if cc > 0:
                    val = clean_text(Atspi.Text.get_text(ti, 0, min(cc, 200)), 200)
                    if val:
                        return val
        except Exception:
            pass
        try:
            vi = el.get_value_iface()
            if vi:
                v = Atspi.Value.get_current_value(vi)
                return f"{v:g}"
        except Exception:
            pass
        return None

    def _extract_url(self, el, raw_role):
        if raw_role == "document web":
            try:
                di = el.get_document_iface()
                if di:
                    for k in ("DocURL", "URI", "url"):
                        v = Atspi.Document.get_attribute_value(di, k)
                        if v and "://" in v:
                            return v
            except Exception:
                pass
        if raw_role in ("entry", "text"):
            nm = (el.get_name() or "").lower()
            if any(k in nm for k in ("address", "location", "url", "search or enter")):
                try:
                    ti = el.get_text_iface()
                    if ti:
                        cc = Atspi.Text.get_character_count(ti)
                        if 0 < cc < 500:
                            txt = Atspi.Text.get_text(ti, 0, cc).strip()
                            if "://" in txt or "." in txt:
                                return txt
                except Exception:
                    pass
        return None

    def handle_walk(self, req):
        self.handles.clear()
        self.next_hid = 1
        app = self._find_app_obj(query=req.get("app"), pid=req.get("pid"))
        if not app:
            return {"ok": False, "error": f"no running app matches {req.get('app')!r}"}
        wins = app["windows"]
        if not wins:
            return {"ok": False, "error": f"{app['name']} has no visible window"}
        win = next((w for w in wins if w["active"]), wins[0])
        root = win["obj"]

        max_visited = int(req.get("max_visited", 4000))
        max_depth = int(req.get("max_depth", 60))
        budget = float(req.get("budget_ms", 2500)) / 1000.0
        started = time.monotonic()

        nodes = []
        widget_rects = []
        visited = [0]
        truncated = [False]
        found_url = [None]
        non_zero_screen = [0]

        def visit(el, depth, quiet):
            if visited[0] >= max_visited or (time.monotonic() - started) > budget:
                truncated[0] = True
                return ""
            visited[0] += 1
            try:
                raw_role = (el.get_role_name() or "").lower()
            except Exception:
                return ""
            short = self._role_short(el, raw_role)
            if found_url[0] is None:
                u = self._extract_url(el, raw_role)
                if u:
                    found_url[0] = u

            own = self._label_of(el, raw_role)
            try:
                st = el.get_state_set()
                enabled = bool(st.contains(Atspi.StateType.ENABLED)) or bool(st.contains(Atspi.StateType.SENSITIVE))
                focused = bool(st.contains(Atspi.StateType.FOCUSED))
                selected = bool(st.contains(Atspi.StateType.SELECTED)) or bool(st.contains(Atspi.StateType.CHECKED))
                showing = bool(st.contains(Atspi.StateType.SHOWING))
                visible = bool(st.contains(Atspi.StateType.VISIBLE))
            except Exception:
                enabled, focused, selected, showing, visible = True, False, False, True, True

            rect_s = (0.0, 0.0, 0.0, 0.0)
            rect_w = (0.0, 0.0, 0.0, 0.0)
            try:
                ci = el.get_component_iface()
                if ci:
                    es = Atspi.Component.get_extents(ci, Atspi.CoordType.SCREEN)
                    ew = Atspi.Component.get_extents(ci, Atspi.CoordType.WINDOW)
                    rect_s = (float(es.x), float(es.y), float(es.width), float(es.height))
                    rect_w = (float(ew.x), float(ew.y), float(ew.width), float(ew.height))
                    if abs(rect_s[0]) > 1.0 or abs(rect_s[1]) > 1.0:
                        non_zero_screen[0] += 1
            except Exception:
                pass

            rect = rect_s if (rect_s[2] > 0.0 and rect_s[3] > 0.0) else rect_w
            has_size = rect[2] > 0.0 and rect[3] > 0.0
            is_leaf = short in LEAF_ROLES
            is_container = short in CONTAINER_ROLES
            is_info = short in INFO_ROLES
            actionable = is_leaf or is_container
            if (showing or visible) and rect_w[2] >= 6.0 and rect_w[3] >= 6.0 and depth > 0 and len(widget_rects) < 160:
                if actionable or raw_role in ("panel", "filler", "terminal", "scroll pane"):
                    widget_rects.append((rect_w[0], rect_w[1], rect_w[2], rect_w[3], actionable))
            show = (not quiet) and (showing or visible) and has_size and (actionable or is_info)

            idx = None
            if show:
                val = self._value_of(el, short)
                if val and val == own:
                    val = None
                acts = self._actions_of(el) if actionable else []
                hid = self._alloc_handle(el, app["pid"], app["name"])
                nodes.append(
                    {
                        "hid": hid,
                        "role": raw_role,
                        "short": short,
                        "label": own,
                        "value": val,
                        "x": rect_s[0],
                        "y": rect_s[1],
                        "w": rect[2],
                        "h": rect[3],
                        "_wx": rect_w[0],
                        "_wy": rect_w[1],
                        "enabled": enabled,
                        "focused": focused,
                        "selected": selected,
                        "actionable": actionable,
                        "actions": acts,
                    }
                )
                idx = len(nodes) - 1

            descend = (not is_leaf or not own) and depth < max_depth
            if is_info and short not in ("heading", "webarea"):
                descend = False
            child_quiet = quiet or is_leaf or short == "heading"
            derived = ""
            if descend:
                try:
                    cc = el.get_child_count()
                except Exception:
                    cc = 0
                for k in range(min(cc, 200)):
                    try:
                        child = el.get_child_at_index(k)
                    except Exception:
                        child = None
                    if not child:
                        continue
                    t = visit(child, depth + 1, child_quiet)
                    if not derived and t:
                        derived = t

            if not own and derived and idx is not None:
                own = derived
                nodes[idx]["label"] = own
            return own or derived

        visit(root, 0, False)

        # Resolve true global screen origin for native Wayland windows whose AT-SPI SCREEN
        # extents are zeroed at (0, 0) while WINDOW extents carry exact relative geometry.
        win_x, win_y = float(win["x"]), float(win["y"])
        win_w, win_h = float(win["w"]), float(win["h"])
        wayland_zero = (abs(win_x) <= 1.0 and abs(win_y) <= 1.0 and non_zero_screen[0] == 0)
        if wayland_zero and win_w > 20.0 and win_h > 20.0:
            key = (app["pid"], int(round(win_w)), int(round(win_h)))
            loc = self._locate_wayland_window(win_w, win_h, widget_rects)
            if loc is not None:
                win_x, win_y = loc
                self.win_origins[key] = (win_x, win_y, time.monotonic())
            elif key in self.win_origins and (time.monotonic() - self.win_origins[key][2]) < 120.0:
                win_x, win_y = self.win_origins[key][0], self.win_origins[key][1]
            else:
                # Fallback before first screenshot: center on primary display
                displays = self._get_displays()
                d0 = displays[0]
                win_x = d0["x"] + max(0.0, (d0["w"] - win_w) * 0.5)
                win_y = d0["y"] + max(0.0, (d0["h"] - win_h) * 0.5)
            for n in nodes:
                n["x"] = win_x + n["_wx"]
                n["y"] = win_y + n["_wy"]
        else:
            key = (app["pid"], int(round(win_w)), int(round(win_h)))
            self.win_origins[key] = (win_x, win_y, time.monotonic())
            for n in nodes:
                if abs(n["x"]) <= 1.0 and abs(n["y"]) <= 1.0 and (abs(n["_wx"]) > 1.0 or abs(n["_wy"]) > 1.0):
                    n["x"] = win_x + n["_wx"]
                    n["y"] = win_y + n["_wy"]
        for n in nodes:
            n.pop("_wx", None)
            n.pop("_wy", None)

        # Drop empty non-actionable clutter and duplicate child text matching a control label
        filtered = []
        for n in nodes:
            empty = (not n["label"]) and (n["value"] is None)
            if empty and (not n["actionable"] or n["short"] in ("row", "cell")):
                continue
            filtered.append(n)

        # Dedupe text nodes repeating an actionable parent right before them
        deduped = []
        for i, n in enumerate(filtered):
            if n["short"] == "text":
                dup = False
                for p in filtered[max(0, i - 8) : i]:
                    if p["actionable"] and p["label"] == n["label"]:
                        dup = True
                        break
                if dup:
                    continue
            deduped.append(n)

        return {
            "ok": True,
            "app": {"pid": app["pid"], "name": app["name"], "raw": app["raw"], "bundle": app["bundle"]},
            "window": {
                "title": win["title"],
                "x": win_x,
                "y": win_y,
                "w": win_w,
                "h": win_h,
                "active": win["active"],
            },
            "url": found_url[0],
            "visited": visited[0],
            "truncated": truncated[0],
            "nodes": deduped,
        }

    def handle_do_action(self, req):
        hid = int(req["hid"])
        entry = self.handles.get(hid)
        if not entry:
            return {"ok": False, "error": "that element no longer exists. Call see again."}
        el, _pid, _app = entry
        try:
            ai = el.get_action_iface()
            if not ai:
                return {"ok": False, "error": "the element does not support actions"}
            n = Atspi.Action.get_n_actions(ai)
            if n <= 0:
                return {"ok": False, "error": "the element has no actions"}
            preferred = ("click", "press", "activate", "toggle", "jump", "open")
            chosen = None
            for want in preferred:
                for k in range(n):
                    nm = (Atspi.Action.get_action_name(ai, k) or "").lower()
                    if nm == want:
                        chosen = k
                        break
                if chosen is not None:
                    break
            if chosen is None:
                chosen = 0
            ok = Atspi.Action.do_action(ai, chosen)
            return {"ok": bool(ok), "action": Atspi.Action.get_action_name(ai, chosen)}
        except Exception as e:
            return {"ok": False, "error": str(e)}

    def handle_set_text(self, req):
        hid = int(req["hid"])
        text = req.get("text", "")
        entry = self.handles.get(hid)
        if not entry:
            return {"ok": False, "error": "that element no longer exists. Call see again."}
        el, _pid, _app = entry
        try:
            eti = el.get_editable_text_iface()
            if not eti:
                return {"ok": False, "error": "element is not directly editable"}
            ok = Atspi.EditableText.set_text_contents(eti, text)
            back = None
            ti = el.get_text_iface()
            if ti:
                cc = Atspi.Text.get_character_count(ti)
                back = Atspi.Text.get_text(ti, 0, min(cc, max(len(text) + 64, 512)))
            return {"ok": bool(ok), "value": back}
        except Exception as e:
            return {"ok": False, "error": str(e)}

    def handle_read_value(self, req):
        hid = int(req["hid"])
        entry = self.handles.get(hid)
        if not entry:
            return {"ok": False, "error": "element not found"}
        el, _pid, _app = entry
        val = self._value_of(el, self._role_short(el, el.get_role_name() or ""))
        return {"ok": True, "value": val}

    def handle_focus(self, req):
        hid = int(req["hid"])
        entry = self.handles.get(hid)
        if not entry:
            return {"ok": False, "error": "that element no longer exists. Call see again."}
        el, _pid, _app = entry
        try:
            ci = el.get_component_iface()
            ok = bool(Atspi.Component.grab_focus(ci)) if ci else False
            st = el.get_state_set()
            focused = bool(st.contains(Atspi.StateType.FOCUSED))
            return {"ok": ok or focused, "focused": focused}
        except Exception as e:
            return {"ok": False, "error": str(e)}

    def handle_focused(self, _req):
        app = self._find_app_obj()
        if not app or not app["windows"]:
            return {"ok": True, "focused": None}
        win = next((w for w in app["windows"] if w["active"]), app["windows"][0])
        root = win["obj"]
        win_x, win_y = float(win["x"]), float(win["y"])
        win_w, win_h = float(win["w"]), float(win["h"])
        key = (app["pid"], int(round(win_w)), int(round(win_h)))
        if abs(win_x) <= 1.0 and abs(win_y) <= 1.0 and key in self.win_origins:
            win_x, win_y = self.win_origins[key][0], self.win_origins[key][1]
        q = [root]
        visited = 0
        found = None
        while q and visited < 1500:
            el = q.pop(0)
            visited += 1
            try:
                st = el.get_state_set()
                if st.contains(Atspi.StateType.FOCUSED):
                    raw_role = (el.get_role_name() or "").lower()
                    short = self._role_short(el, raw_role)
                    label = self._label_of(el, raw_role)
                    val = self._value_of(el, short)
                    hid = self._alloc_handle(el, app["pid"], app["name"])
                    fx, fy, fw, fh = 0.0, 0.0, 0.0, 0.0
                    try:
                        ci = el.get_component_iface()
                        if ci:
                            es = Atspi.Component.get_extents(ci, Atspi.CoordType.SCREEN)
                            ew = Atspi.Component.get_extents(ci, Atspi.CoordType.WINDOW)
                            if abs(es.x) > 1 or abs(es.y) > 1:
                                fx, fy, fw, fh = float(es.x), float(es.y), float(es.width), float(es.height)
                            elif ew.width > 0 and ew.height > 0:
                                fx, fy, fw, fh = win_x + float(ew.x), win_y + float(ew.y), float(ew.width), float(ew.height)
                    except Exception:
                        pass
                    found = {
                        "hid": hid,
                        "role": raw_role,
                        "short": short,
                        "label": label,
                        "value": val,
                        "chars": len(val) if val else 0,
                        "x": fx,
                        "y": fy,
                        "w": fw,
                        "h": fh,
                        "app": app["name"],
                        "bundle": app["bundle"],
                        "pid": app["pid"],
                    }
                    break
                for k in range(min(el.get_child_count(), 100)):
                    c = el.get_child_at_index(k)
                    if c:
                        q.append(c)
            except Exception:
                continue
        return {
            "ok": True,
            "focused": found,
            "app": {"pid": app["pid"], "name": app["name"], "bundle": app["bundle"]},
            "window": {"x": win_x, "y": win_y, "w": win_w, "h": win_h},
        }

    def handle_digest(self, req):
        app = self._find_app_obj(query=req.get("app"), pid=req.get("pid"))
        if not app:
            return {"ok": True, "digest": 0}
        h = hashlib.blake2b(digest_size=8)
        h.update(str(len(app["windows"])).encode())
        win = next((w for w in app["windows"] if w["active"]), app["windows"][0] if app["windows"] else None)
        if win:
            h.update(win["title"].encode("utf-8", errors="ignore"))
            q = [win["obj"]]
            visited = 0
            started = time.monotonic()
            while q and visited < 280 and (time.monotonic() - started) < 0.16:
                el = q.pop(0)
                visited += 1
                try:
                    raw_role = (el.get_role_name() or "").lower()
                    nm = el.get_name() or ""
                    st = el.get_state_set()
                    flags = (
                        int(st.contains(Atspi.StateType.FOCUSED))
                        | (int(st.contains(Atspi.StateType.SELECTED)) << 1)
                        | (int(st.contains(Atspi.StateType.CHECKED)) << 2)
                        | (int(st.contains(Atspi.StateType.ENABLED)) << 3)
                    )
                    val = ""
                    if raw_role in ("text", "entry", "label", "static", "spin button"):
                        ti = el.get_text_iface()
                        if ti:
                            cc = Atspi.Text.get_character_count(ti)
                            if cc > 0:
                                val = Atspi.Text.get_text(ti, 0, min(cc, 120))
                    h.update(f"{raw_role}|{nm}|{val}|{flags}\n".encode("utf-8", errors="ignore"))
                    for k in range(min(el.get_child_count(), 60)):
                        c = el.get_child_at_index(k)
                        if c:
                            q.append(c)
                except Exception:
                    continue
        if req.get("hid") and int(req["hid"]) in self.handles:
            el, _, _ = self.handles[int(req["hid"])]
            try:
                val = self._value_of(el, self._role_short(el, el.get_role_name() or "")) or ""
                h.update(val.encode("utf-8", errors="ignore"))
            except Exception:
                pass
        return {"ok": True, "digest": int.from_bytes(h.digest(), "little")}

    def handle_label_chain(self, req):
        hid = int(req["hid"])
        entry = self.handles.get(hid)
        if not entry:
            return {"ok": True, "labels": [], "control": False}
        el, _, _ = entry
        labels = []
        in_control = False
        cur = el
        for _ in range(5):
            if not cur:
                break
            try:
                rr = (cur.get_role_name() or "").lower()
                short = self._role_short(cur, rr)
                lb = self._label_of(cur, rr)
                if lb and lb not in labels:
                    labels.append(lb)
                if short in CONTROL_ROLES:
                    in_control = True
                    break
                cur = cur.get_parent()
            except Exception:
                break
        return {"ok": True, "labels": labels, "control": in_control}

    def handle_inspect(self, req):
        hid = int(req["hid"])
        entry = self.handles.get(hid)
        if not entry:
            return {"ok": False, "error": "element not found"}
        el, _, _ = entry
        rr = (el.get_role_name() or "").lower()
        short = self._role_short(el, rr)
        label = self._label_of(el, rr)
        val = self._value_of(el, short)
        acts = self._actions_of(el)
        try:
            ext = el.get_extents(Atspi.CoordType.SCREEN)
            rect = f"({ext.x},{ext.y} {ext.width}x{ext.height})"
        except Exception:
            rect = "(unknown)"
        try:
            states = [s.value_nick for s in el.get_state_set().get_states()]
        except Exception:
            states = []
        lines = [
            f'{short} "{label}" (atspi role {rr})',
            f"rect: {rect}",
            f"value: {val!r}",
            f"actions: {', '.join(acts)}",
            f"states: {', '.join(states)}",
            "children:",
        ]
        for k in range(min(el.get_child_count(), 25)):
            c = el.get_child_at_index(k)
            if not c:
                continue
            cr = (c.get_role_name() or "").lower()
            cl = self._label_of(c, cr)
            lines.append(f'  {cr} "{cl}"')
        return {"ok": True, "text": "\n".join(lines)}

    def handle_open(self, req):
        name = (req.get("name") or "").strip()
        target = (req.get("target") or "").strip()
        if not name and not target:
            return {"ok": False, "error": "give a name or a target to open"}
        if target and not name:
            if "://" in target:
                Gio.AppInfo.launch_default_for_uri(target, None)
            else:
                subprocess.Popen(
                    ["xdg-open", target],
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
            return {"ok": True, "opened": target}

        q = name.lower()
        match = None
        for rec in self.desktop_index["all"]:
            if rec["id"].lower() in (q, f"{q}.desktop") or rec["name"].lower() == q or rec["base"] == q:
                match = rec
                break
        if not match:
            for rec in self.desktop_index["all"]:
                if q in rec["name"].lower() or q in rec["id"].lower() or q in rec["base"]:
                    match = rec
                    break
        if match:
            info = match["info"]
            if target:
                if "://" in target:
                    info.launch_uris([target], None)
                else:
                    info.launch([Gio.File.new_for_path(target)], None)
            else:
                info.launch([], None)
            return {"ok": True, "opened": match["name"] or name}

        # Fallback: direct executable on PATH
        cmd = [name] + ([target] if target else [])
        try:
            subprocess.Popen(
                cmd,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            return {"ok": True, "opened": name}
        except Exception as e:
            return {"ok": False, "error": f"could not open {name!r}: {e}"}

    def handle_activate(self, req):
        app = self._find_app_obj(query=req.get("app"), pid=req.get("pid"))
        if not app or not app["windows"]:
            return {"ok": False, "error": "no matching window to activate"}
        win = app["windows"][0]["obj"]
        done = False
        # Launching a single-instance desktop app raises its existing window cleanly on GNOME Wayland.
        rec = self.desktop_index["by_id"].get(app["bundle"].lower()) or self.desktop_index["by_exec"].get(app["raw"].lower())
        if rec:
            try:
                rec["info"].launch([], None)
                done = True
            except Exception:
                pass
        if not done:
            try:
                ci = win.get_component_iface()
                if ci and Atspi.Component.grab_focus(ci):
                    done = True
            except Exception:
                pass
        return {"ok": done, "name": app["name"]}

    def handle_hide(self, req):
        app = self._find_app_obj(query=req.get("app"), pid=req.get("pid"))
        if not app or not app["windows"]:
            return {"ok": False, "error": "no matching window to hide"}
        win = app["windows"][0]["obj"]
        try:
            ai = win.get_action_iface()
            if ai:
                for k in range(Atspi.Action.get_n_actions(ai)):
                    nm = (Atspi.Action.get_action_name(ai, k) or "").lower()
                    if "minimize" in nm:
                        if Atspi.Action.do_action(ai, k):
                            return {"ok": True, "name": app["name"]}
        except Exception:
            pass
        return {"ok": False, "error": f"{app['name']} does not expose window.minimize via AT-SPI"}

    def handle_quit(self, req):
        app = self._find_app_obj(query=req.get("app"), pid=req.get("pid"))
        if not app:
            return {"ok": False, "error": "no matching app to quit"}
        pid = app["pid"]
        if pid > 1:
            try:
                os.kill(pid, signal.SIGTERM)
                return {"ok": True, "name": app["name"]}
            except Exception as e:
                return {"ok": False, "error": str(e)}
        return {"ok": False, "error": "unknown pid"}

    def dispatch(self, req):
        cmd = req.get("cmd", "")
        if cmd == "ping":
            return {"ok": True, "atspi": Atspi.get_desktop_count() > 0}
        if cmd == "displays":
            return {"ok": True, "displays": self._get_displays()}
        if cmd == "screenshot":
            return self.handle_screenshot(req)
        if cmd == "apps":
            return self.handle_apps(req)
        if cmd == "walk":
            return self.handle_walk(req)
        if cmd == "do_action":
            return self.handle_do_action(req)
        if cmd == "set_text":
            return self.handle_set_text(req)
        if cmd == "read_value":
            return self.handle_read_value(req)
        if cmd == "focus":
            return self.handle_focus(req)
        if cmd == "focused":
            return self.handle_focused(req)
        if cmd == "digest":
            return self.handle_digest(req)
        if cmd == "label_chain":
            return self.handle_label_chain(req)
        if cmd == "inspect":
            return self.handle_inspect(req)
        if cmd == "open":
            return self.handle_open(req)
        if cmd == "activate":
            return self.handle_activate(req)
        if cmd == "hide":
            return self.handle_hide(req)
        if cmd == "quit":
            return self.handle_quit(req)
        return {"ok": False, "error": f"unknown command {cmd!r}"}


def main():
    bridge = DesktopBridge()
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
            resp = bridge.dispatch(req)
        except Exception as e:
            resp = {"ok": False, "error": str(e)}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
