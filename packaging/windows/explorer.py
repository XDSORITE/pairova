"""Uses the Store version's right-click menu the way Explorer does: through COM, in its own process."""
from ctypes import HRESULT, POINTER, byref, c_int, c_ulong, c_void_p, c_wchar_p, oledll

import comtypes
from comtypes import COMMETHOD, GUID, IUnknown

CLSID = GUID("{6f1a3c52-9d0e-4b57-8a35-0c47110a7e21}")
LOCAL_SERVER = 4


class IShellItem(IUnknown):
    _iid_ = GUID("{43826d1e-e718-42ee-bc55-a1e261c37bfe}")
    _methods_ = []


class IShellItemArray(IUnknown):
    _iid_ = GUID("{b63ea76d-1f85-456f-a19c-48159efa858b}")
    _methods_ = []


class IExplorerCommand(IUnknown):
    _iid_ = GUID("{a08ce4d0-fa25-44ab-b57c-c7b1c323e0b9}")


class IEnumExplorerCommand(IUnknown):
    _iid_ = GUID("{a88826f8-186f-4987-aade-ea0cef8fbfe8}")
    _methods_ = [
        COMMETHOD([], HRESULT, "Next", (["in"], c_ulong), (["in"], POINTER(POINTER(IExplorerCommand))), (["in"], POINTER(c_ulong))),
    ]


IExplorerCommand._methods_ = [
    COMMETHOD([], HRESULT, "GetTitle", (["in"], POINTER(IShellItemArray)), (["out"], POINTER(c_wchar_p))),
    COMMETHOD([], HRESULT, "GetIcon", (["in"], POINTER(IShellItemArray)), (["out"], POINTER(c_wchar_p))),
    COMMETHOD([], HRESULT, "GetToolTip", (["in"], POINTER(IShellItemArray)), (["out"], POINTER(c_wchar_p))),
    COMMETHOD([], HRESULT, "GetCanonicalName", (["out"], POINTER(GUID))),
    COMMETHOD([], HRESULT, "GetState", (["in"], POINTER(IShellItemArray)), (["in"], c_int), (["out"], POINTER(c_int))),
    COMMETHOD([], HRESULT, "Invoke", (["in"], POINTER(IShellItemArray)), (["in"], c_void_p)),
    COMMETHOD([], HRESULT, "GetFlags", (["out"], POINTER(c_int))),
    COMMETHOD([], HRESULT, "EnumSubCommands", (["out"], POINTER(POINTER(IEnumExplorerCommand)))),
]


def menu(path, pick):
    """Open the menu on `path` and pick an entry. Returns the title and all entries."""
    item, items = POINTER(IShellItem)(), POINTER(IShellItemArray)()
    oledll.shell32.SHCreateItemFromParsingName(c_wchar_p(path), None, byref(IShellItem._iid_), byref(item))
    oledll.shell32.SHCreateShellItemArrayFromShellItem(item, byref(IShellItemArray._iid_), byref(items))
    root = comtypes.CoCreateInstance(CLSID, IExplorerCommand, LOCAL_SERVER)
    assert root.GetState(items, 1) == 0, "the menu is hidden"
    assert root.GetFlags() & 1, "no submenu"
    print("icon", root.GetIcon(items))
    sub, names = root.EnumSubCommands(), []
    while True:
        c, n = POINTER(IExplorerCommand)(), c_ulong()
        sub.Next(1, byref(c), byref(n))
        if not n.value:
            break
        names.append(c.GetTitle(items))
        if names[-1] == pick:
            c.Invoke(items, None)
    return root.GetTitle(items), names
