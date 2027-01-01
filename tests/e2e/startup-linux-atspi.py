#!/usr/bin/env python3
import argparse
import json
import sys
import time

import pyatspi


def walk(node):
    yield node
    try:
        count = node.childCount
    except Exception:
        return
    for index in range(count):
        try:
            child = node.getChildAtIndex(index)
        except Exception:
            continue
        if child is not None:
            yield from walk(child)


def find_dialog(pid, timeout, need_content):
    deadline = time.time() + timeout
    last_error = None
    while time.time() < deadline:
        try:
            desktop = pyatspi.Registry.getDesktop(0)
            apps = [desktop.getChildAtIndex(i) for i in range(desktop.childCount)]
        except Exception as error:
            last_error = str(error)
            apps = []
        for app in apps:
            if app is None:
                continue
            try:
                app_pid = app.get_process_id()
            except Exception:
                app_pid = None
            if app_pid is not None and app_pid != pid:
                continue
            for node in walk(app):
                try:
                    name = (node.name or "").strip()
                    role = node.getRole()
                except Exception:
                    continue
                if name != "Melomae":
                    continue
                if role not in (pyatspi.ROLE_DIALOG, pyatspi.ROLE_ALERT):
                    continue
                labels, buttons = collect(node)
                if not need_content or (labels and buttons):
                    return node, labels, buttons
        time.sleep(0.2)
    return None, [], []


def collect(dialog):
    labels = []
    buttons = []
    for node in walk(dialog):
        try:
            role = node.getRole()
            name = (node.name or "").strip()
        except Exception:
            continue
        if not name:
            continue
        if role in (pyatspi.ROLE_LABEL, pyatspi.ROLE_TEXT, pyatspi.ROLE_STATIC):
            if name not in labels:
                labels.append(name)
        elif role == pyatspi.ROLE_PUSH_BUTTON:
            if name not in buttons:
                buttons.append(name)
    return labels, buttons


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=["read", "click", "dump"])
    parser.add_argument("--pid", type=int, required=True)
    parser.add_argument("--timeout", type=float, default=10.0)
    parser.add_argument("--button", default="OK")
    args = parser.parse_args()

    if args.command == "dump":
        apps = []
        try:
            desktop = pyatspi.Registry.getDesktop(0)
            for index in range(desktop.childCount):
                app = desktop.getChildAtIndex(index)
                if app is None:
                    continue
                try:
                    app_pid = app.get_process_id()
                except Exception:
                    app_pid = None
                if app_pid is not None and app_pid != args.pid:
                    continue
                nodes = []
                for node in walk(app):
                    try:
                        nodes.append(
                            {
                                "role": node.getRoleName(),
                                "name": (node.name or "")[:160],
                            }
                        )
                    except Exception:
                        pass
                    if len(nodes) >= 400:
                        break
                apps.append(
                    {
                        "pid": app_pid,
                        "name": getattr(app, "name", None),
                        "nodes": nodes,
                    }
                )
        except Exception as error:
            print(json.dumps({"apps": [], "error": str(error)}))
            return 1
        print(json.dumps({"apps": apps}))
        return 0

    need_content = args.command == "read"
    dialog, labels, buttons = find_dialog(args.pid, args.timeout, need_content)
    if dialog is None:
        print(json.dumps({"found": False, "error": "dialog not found"}))
        return 1
    title = (dialog.name or "").strip()
    if args.command == "read":
        print(json.dumps({"found": True, "title": title, "labels": labels, "buttons": buttons}))
        return 0

    target = None
    for node in walk(dialog):
        try:
            if node.getRole() != pyatspi.ROLE_PUSH_BUTTON:
                continue
            name = (node.name or "").strip()
            if name == args.button:
                target = node
                break
        except Exception:
            continue
    if target is None:
        print(json.dumps({"found": True, "clicked": False, "error": f"button {args.button} not found"}))
        return 1
    try:
        target.queryAction().doAction(0)
    except Exception as error:
        print(json.dumps({"found": True, "clicked": False, "error": str(error)}))
        return 1
    print(json.dumps({"found": True, "clicked": True}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
