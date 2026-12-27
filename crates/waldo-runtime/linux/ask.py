#!/usr/bin/env python3
"""Waldo hard-stop gate dialog for Linux (GTK 4 with zenity fallback).

Exit codes match macOS ask.swift:
  0   deny (also timeout, close, or parent gone)
  10  allow once
  11  allow for N minutes
  12  stop everything
"""
import argparse
import os
import subprocess
import sys


def parse_args():
    p = argparse.ArgumentParser()
    p.add_argument("--title", default="Waldo")
    p.add_argument("--body", default="")
    p.add_argument("--timeout", type=int, default=120)
    p.add_argument("--minutes", type=int, default=0)
    return p.parse_args()


def run_gtk(args):
    import gi
    gi.require_version("Gtk", "4.0")
    from gi.repository import GLib, Gtk

    code = [0]
    remaining = [max(1, args.timeout)]

    app = Gtk.Application(application_id=f"com.justusewaldo.ask.p{os.getpid()}")

    def on_activate(a):
        win = Gtk.ApplicationWindow(application=a, title=f"Waldo: {args.title}")
        win.set_default_size(460, -1)
        win.set_resizable(False)
        win.set_modal(True)

        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        box.set_margin_top(20)
        box.set_margin_bottom(18)
        box.set_margin_start(22)
        box.set_margin_end(22)

        hdr = Gtk.Label(label=args.title, xalign=0)
        hdr.add_css_class("title-3")
        box.append(hdr)

        body = Gtk.Label(label=args.body, xalign=0, wrap=True, max_width_chars=54)
        body.set_selectable(False)
        box.append(body)

        countdown = Gtk.Label(
            label=f"No answer in {remaining[0]} seconds counts as no.",
            xalign=0,
        )
        countdown.add_css_class("dim-label")
        box.append(countdown)

        note = Gtk.Label(label="", xalign=0)
        note.add_css_class("warning")
        box.append(note)

        row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10)
        row.set_margin_top(6)

        stop_btn = Gtk.Button(label="Stop everything")
        stop_btn.add_css_class("destructive-action")
        stop_btn.set_can_focus(False)
        stop_btn.connect("clicked", lambda *_: (code.__setitem__(0, 12), win.close()))
        row.append(stop_btn)

        spacer = Gtk.Box()
        spacer.set_hexpand(True)
        row.append(spacer)

        allow_title = f"Allow for {args.minutes} minutes" if args.minutes > 0 else "Allow once"
        allow_btn = Gtk.Button(label=allow_title)
        # Never take keyboard focus so stray keystrokes cannot approve.
        allow_btn.set_can_focus(False)
        allow_btn.set_focus_on_click(False)
        click_gesture = Gtk.GestureClick.new()

        def on_allow_click(_gesture, n_press, _x, _y):
            if n_press >= 1:
                code[0] = 11 if args.minutes > 0 else 10
                win.close()

        click_gesture.connect("released", on_allow_click)
        allow_btn.add_controller(click_gesture)
        row.append(allow_btn)

        deny_btn = Gtk.Button(label="Deny")
        deny_btn.add_css_class("suggested-action")
        deny_btn.connect("clicked", lambda *_: (code.__setitem__(0, 0), win.close()))
        row.append(deny_btn)

        box.append(row)
        win.set_child(box)
        win.set_default_widget(deny_btn)

        def tick():
            if os.getppid() == 1:
                code[0] = 0
                win.close()
                return False
            remaining[0] -= 1
            if remaining[0] <= 0:
                code[0] = 0
                win.close()
                return False
            countdown.set_label(f"No answer in {remaining[0]} seconds counts as no.")
            return True

        GLib.timeout_add_seconds(1, tick)
        win.present()

    app.connect("activate", on_activate)
    app.run([])
    return code[0]


def run_zenity(args):
    allow_title = f"Allow for {args.minutes} minutes" if args.minutes > 0 else "Allow once"
    res = subprocess.run(
        [
            "zenity",
            "--question",
            "--title",
            f"Waldo: {args.title}",
            "--text",
            args.body,
            "--ok-label",
            "Deny",
            "--cancel-label",
            allow_title,
            "--extra-button",
            "Stop everything",
            "--timeout",
            str(max(1, args.timeout)),
        ],
        capture_output=True,
        text=True,
    )
    if "Stop everything" in (res.stdout or ""):
        return 12
    # Cancel button was mapped to Allow so pressing Enter hits Deny (code 0).
    if res.returncode == 1:
        return 11 if args.minutes > 0 else 10
    return 0


def main():
    args = parse_args()
    try:
        rc = run_gtk(args)
    except Exception:
        try:
            rc = run_zenity(args)
        except Exception:
            rc = 0
    sys.exit(rc)


if __name__ == "__main__":
    main()
