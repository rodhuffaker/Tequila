"""GTK3 chooser helper for the Linux common-file-dialog backend."""
import json
import os
import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gtk


def windows_glob(pattern, filename):
    """Match a Windows filename pattern without host case sensitivity."""
    pattern = pattern.casefold()
    filename = filename.casefold()
    if pattern == "*.*":
        pattern = "*"
    # Windows common-dialog filters use `*` as a filename wildcard. Support
    # `?` too, while treating bracket characters literally (unlike fnmatch).
    p = n = 0
    last_star = -1
    retry = 0
    while n < len(filename):
        if p < len(pattern) and (pattern[p] == "?" or pattern[p] == filename[n]):
            p += 1
            n += 1
        elif p < len(pattern) and pattern[p] == "*":
            last_star = p
            p += 1
            retry = n
        elif last_star >= 0:
            p = last_star + 1
            retry += 1
            n = retry
        else:
            return False
    while p < len(pattern) and pattern[p] == "*":
        p += 1
    return p == len(pattern)


def main():
    request = json.load(sys.stdin)
    action = Gtk.FileChooserAction.SAVE if request["save"] else Gtk.FileChooserAction.OPEN
    accept = Gtk.STOCK_SAVE if request["save"] else Gtk.STOCK_OPEN
    dialog = Gtk.FileChooserDialog(
        title=request.get("title") or ("Save As" if request["save"] else "Open"),
        action=action,
        buttons=(Gtk.STOCK_CANCEL, Gtk.ResponseType.CANCEL, accept, Gtk.ResponseType.ACCEPT),
    )
    dialog.set_modal(True)
    if request["save"]:
        dialog.set_do_overwrite_confirmation(True)
    if request.get("initial_path"):
        dialog.set_current_folder(request["initial_path"])
    if request.get("initial_name"):
        dialog.set_current_name(request["initial_name"])

    filters = []
    for item in request["filters"]:
        file_filter = Gtk.FileFilter()
        file_filter.set_name(item["name"])
        patterns = item["patterns"]

        def match(info, patterns=patterns):
            name = info.filename or info.display_name or ""
            name = os.path.basename(name)
            return any(windows_glob(pattern, name) for pattern in patterns)

        file_filter.add_custom(Gtk.FileFilterFlags.FILENAME, match)
        dialog.add_filter(file_filter)
        filters.append(file_filter)
    index = request.get("filter_index", 0)
    if filters:
        dialog.set_filter(filters[index - 1] if 1 <= index <= len(filters) else filters[0])

    if dialog.run() == Gtk.ResponseType.ACCEPT:
        active = dialog.get_filter()
        selected_index = next((i + 1 for i, item in enumerate(filters) if item == active), 0)
        print(json.dumps({"path": dialog.get_filename(), "filter_index": selected_index}))
    dialog.destroy()
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(str(error), file=sys.stderr)
        raise
