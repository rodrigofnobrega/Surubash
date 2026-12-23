"""Serviço falso de notificações. Grava cada chamada em uma linha de JSON no arquivo recebido.

O método Click, que só existe aqui, imita o clique: envia a autorização e a ação, como o Plasma.
"""
import json
import sys

from gi.repository import Gio, GLib

NAME = "org.freedesktop.Notifications"
PATH = "/org/freedesktop/Notifications"
XML = f"""<node><interface name="{NAME}">
<method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/>
<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="as" direction="in"/><arg type="a{{sv}}" direction="in"/><arg type="i" direction="in"/>
<arg type="u" direction="out"/></method>
<method name="CloseNotification"><arg type="u" direction="in"/></method>
<method name="Click"><arg type="u" direction="in"/><arg type="s" direction="in"/></method>
</interface></node>"""

last_id = 0


def record(**entry):
    with open(sys.argv[1], "a") as file:
        file.write(json.dumps(entry) + "\n")


def call(connection, _sender, _path, _interface, method, parameters, invocation):
    global last_id
    values = parameters.unpack()
    result = None
    if method == "Notify":
        app, replaced, _icon, title, body, actions, hints, _timeout = values
        last_id += 1
        number = replaced or last_id
        record(id=number, app=app, desktop=hints.get("desktop-entry"), title=title, body=body, actions=actions)
        result = GLib.Variant("(u)", (number,))
    elif method == "CloseNotification":
        record(closed=values[0])
    else:
        number, token = values
        for signal, value in (("ActivationToken", token), ("ActionInvoked", "default")):
            arguments = GLib.Variant("(us)", (number, value))
            connection.emit_signal(None, PATH, NAME, signal, arguments)
    invocation.return_value(result)


def register(connection, _name):
    interface = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    connection.register_object(PATH, interface, call, None, None)


loop = GLib.MainLoop()
lost = lambda *_: loop.quit()
Gio.bus_own_name(Gio.BusType.SESSION, NAME, Gio.BusNameOwnerFlags.NONE, register, None, lost)
loop.run()
