#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Stand in for a sound server holding three cards on a PRIVATE session bus.

Card 90 yields to a higher priority. Cards 91 and 93 always refuse. Card 93
still allows its name to be replaced, as sound servers do. Used by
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

try:
    GLib.MainLoop().run()
except KeyboardInterrupt:
    sys.exit(0)
