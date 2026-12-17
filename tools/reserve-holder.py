#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Stand in for a sound server holding four cards on a PRIVATE session bus.

Card 90 yields to a higher priority. Cards 91 and 93 always refuse. Card 93
still allows its name to be replaced, as sound servers do. Card 94 behaves
like WirePlumber: it yields and asks for the name again at once. It never
reclaims the card if it wins that race and is then replaced, or if the new
owner cannot answer its own RequestRelease. Used by
scripts/test-alsa-reservation.sh. Never run it on the desktop bus.
"""

import sys

from gi.repository import Gio, GLib

XML = """<node><interface name="org.freedesktop.ReserveDevice1">
<method name="RequestRelease"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
</interface></node>"""

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
interface = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
owned = []

for card, yields, replaceable in ((90, True, True), (91, False, False), (93, False, True)):
    name = f"org.freedesktop.ReserveDevice1.Audio{card}"

    def call(*args, yields=yields):
        priority = args[5].unpack()[0]
        args[6].return_value(GLib.Variant("(b)", (yields and priority > 0,)))

    bus.register_object(f"/org/freedesktop/ReserveDevice1/Audio{card}", interface, call)
    flags = Gio.BusNameOwnerFlags.ALLOW_REPLACEMENT if replaceable else Gio.BusNameOwnerFlags.NONE
    owned.append(Gio.bus_own_name_on_connection(
        bus, name, flags, lambda *_: print("ready", flush=True), None))

EAGER = "org.freedesktop.ReserveDevice1.Audio94"
stuck = False


def bus_call(method, args):
    return bus.call_sync(
        "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
        method, args, None, Gio.DBusCallFlags.NONE, -1, None).unpack()[0]


def claim():
    # ALLOW_REPLACEMENT | DO_NOT_QUEUE; 1 means this process now owns it.
    return bus_call("RequestName", GLib.Variant("(su)", (EAGER, 5))) == 1


def answered(connection, result):
    global stuck
    try:
        connection.call_finish(result)
    except GLib.Error:
        return
    stuck = False


def release_then_reclaim(*args):
    global stuck
    bus_call("ReleaseName", GLib.Variant("(s)", (EAGER,)))
    args[6].return_value(GLib.Variant("(b)", (True,)))
    stuck = claim()
    if not stuck:
        # Unanswered counts as failed, so stay stuck until a reply arrives.
        stuck = True
        bus.call(
            EAGER, "/org/freedesktop/ReserveDevice1/Audio94",
            "org.freedesktop.ReserveDevice1", "RequestRelease",
            GLib.Variant("(i)", (-20,)), None, Gio.DBusCallFlags.NONE, 2000, None,
            answered)


def freed(*args):
    name, _, new_owner = args[5].unpack()
    if name == EAGER and not new_owner and not stuck:
        claim()


bus.register_object("/org/freedesktop/ReserveDevice1/Audio94", interface, release_then_reclaim)
bus.signal_subscribe(
    "org.freedesktop.DBus", "org.freedesktop.DBus", "NameOwnerChanged",
    "/org/freedesktop/DBus", EAGER, Gio.DBusSignalFlags.NONE, freed)
if claim():
    print("ready", flush=True)

try:
    GLib.MainLoop().run()
except KeyboardInterrupt:
    sys.exit(0)
