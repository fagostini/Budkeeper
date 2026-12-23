#!/usr/bin/python3
"""Simulated headphones for testing the window without hardware: 3 EQ bands, one battery.

Run on a private bus, so it can't clash with the real service:
    GTK_A11Y=none ADW_DISABLE_PORTAL=1 GTK_USE_PORTAL=0 dbus-run-session -- \\
        sh -c 'tools/fake_service.py & sleep 1; target/debug/budkeeper-app'
Keep the variables: GTK_A11Y=none stops a second accessibility service from
deleting the desktop's own socket, and the others avoid waiting for portals.
"""
from gi.repository import Gio, GLib

NAME, PATH = "io.github.fagostini.Budkeeper.Daemon1", "/io/github/fagostini/Budkeeper/Daemon1"
DEVICES = "a(ssaybybybbbybbbad(dd))"
XML = f"""<node><interface name="{NAME}">
<method name="Devices"><arg direction="out" type="{DEVICES}"/></method>
<method name="SetAnc"><arg direction="in" type="b"/></method>
<method name="SetTransparency"><arg direction="in" type="y"/></method>
<method name="SetTransparencyStrength"><arg direction="in" type="y"/></method>
<method name="SetAdaptive"><arg direction="in" type="b"/></method>
<method name="SetWind"><arg direction="in" type="y"/></method>
<method name="SetTouch"><arg direction="in" type="b"/></method>
<method name="SetEq"><arg direction="in" type="ad"/></method>
<signal name="Changed"><arg type="{DEVICES}"/></signal>
</interface></node>"""
state = {"SetAnc": False, "SetTransparency": 40, "transparency_levels": True, "SetTransparencyStrength": 0, "has_strength": False, "SetAdaptive": False, "has_adaptive": True, "SetWind": 2}
touch = {"SetTouch": True}
eq = [2.0, 0.0, -10.0]


def devices():
    device = ("Simulated <Headset>", "1.0", [55], *state.values(), True, touch["SetTouch"], True, eq, (-10.0, 10.0))
    return GLib.Variant(f"({DEVICES})", ([device],))


def call(bus, _sender, _path, _iface, method, args, invocation):
    if method == "Devices":
        return invocation.return_value(devices())
    value = args.unpack()[0]
    print(method, value, flush=True)
    if method == "SetTransparency" and value == 100:
        return invocation.return_dbus_error(f"{NAME}.Error", "simulated failure")
    if method == "SetEq":
        eq[:] = value
    elif method == "SetTouch":
        touch[method] = value
    else:
        state[method] = value
    bus.emit_signal(None, PATH, NAME, "Changed", devices())
    invocation.return_value(None)


def serve(bus, _name):
    bus.register_object(PATH, Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], call, None, None)


Gio.bus_own_name(Gio.BusType.SESSION, NAME, Gio.BusNameOwnerFlags.NONE, serve, None, None)
GLib.MainLoop().run()
