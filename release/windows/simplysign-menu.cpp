#include <windows.h>
#include <uiautomation.h>
#include <wrl/client.h>
#include <cstdio>
#include <string_view>

using Microsoft::WRL::ComPtr;

static constexpr bool OwnsItem(int client, int item) {
    return client > 0 && item == client;
}

static constexpr bool OwnsMenu(int client, int menu, DWORD windowOwner) {
    return OwnsItem(client, menu) && windowOwner == static_cast<DWORD>(client);
}

struct MenuActions {
    int connect = 0;
    int disconnect = 0;

    constexpr bool Observe(std::wstring_view name, bool leaving) {
        const bool enters = name == L"Connect to SimplySign";
        const bool leaves = name == L"Disconnect from SimplySign";
        connect += enters;
        disconnect += leaves;
        return leaving ? leaves : enters;
    }

    constexpr bool Matches(bool leaving) const {
        return connect == (leaving ? 0 : 1) && disconnect == (leaving ? 1 : 0);
    }
};

// Compile-time tests exercise the same decisions as the real UI Automation calls.
static_assert(OwnsMenu(42, 42, 42));
static_assert(!OwnsMenu(42, 42, 43));
static_assert(!OwnsMenu(42, 43, 42));
static_assert(!OwnsItem(42, 43));
static_assert(OwnsItem(42, 42));

static constexpr bool MenuTransitions() {
    MenuActions empty, connected, disconnected, both, duplicate;
    const auto connect = L"Connect to SimplySign";
    const auto disconnect = L"Disconnect from SimplySign";
    both.Observe(connect, true);
    both.Observe(disconnect, true);
    duplicate.Observe(connect, false);
    duplicate.Observe(connect, false);
    return !empty.Matches(false) && !empty.Matches(true) &&
           !both.Matches(false) && !both.Matches(true) && !duplicate.Matches(false) &&
           connected.Observe(disconnect, true) && connected.Matches(true) && !connected.Matches(false) &&
           disconnected.Observe(connect, false) && disconnected.Matches(false) && !disconnected.Matches(true);
}
static_assert(MenuTransitions());

static ComPtr<IUIAutomationElementArray> Find(IUIAutomation* uia, IUIAutomationElement* parent,
                                              TreeScope scope, PROPERTYID property, VARIANT value) {
    ComPtr<IUIAutomationCondition> condition;
    ComPtr<IUIAutomationElementArray> matches;
    if (SUCCEEDED(uia->CreatePropertyCondition(property, value, &condition))) {
        parent->FindAll(scope, condition.Get(), &matches);
    }
    return matches;
}

static int Count(IUIAutomationElementArray* elements) {
    int count = 0;
    return elements && SUCCEEDED(elements->get_Length(&count)) ? count : -1;
}

static ComPtr<IUIAutomationElement> OpenMenu(IUIAutomation* uia, int client) {
    ComPtr<IUIAutomationElement> root;
    ComPtr<IUIAutomationCondition> all;
    ComPtr<IUIAutomationElementArray> windows;
    if (FAILED(uia->GetRootElement(&root)) || FAILED(uia->CreateTrueCondition(&all)) ||
        FAILED(root->FindAll(TreeScope_Children, all.Get(), &windows))) return {};

    ComPtr<IUIAutomationElement> icon;
    // The shell owns the icon. Its name is only a locator, not an identity check.
    DWORD shell = 0;
    if (!GetWindowThreadProcessId(GetShellWindow(), &shell)) return {};
    const wchar_t* names[] = {L"SimplySign Desktop", L"SimplySign Desktop\nStatus: connected",
                              L"SimplySign Desktop\nStatus: not connected"};
    bool disconnectedStatus = false;
    for (int i = 0, length = Count(windows.Get()); i < length; ++i) {
        ComPtr<IUIAutomationElement> window;
        BSTR cls = nullptr;
        int pid = 0;
        if (FAILED(windows->GetElement(i, &window)) || FAILED(window->get_CurrentProcessId(&pid)) ||
            static_cast<DWORD>(pid) != shell || FAILED(window->get_CurrentClassName(&cls))) continue;
        const bool tray = cls && (std::wstring_view(cls) == L"Shell_TrayWnd" ||
                                  std::wstring_view(cls) == L"NotifyIconOverflowWindow" ||
                                  std::wstring_view(cls) == L"TopLevelWindowForOverflowXamlIsland");
        SysFreeString(cls);
        if (!tray) continue;
        for (const wchar_t* name : names) {
            VARIANT value{};
            value.vt = VT_BSTR;
            value.bstrVal = SysAllocString(name);
            if (!value.bstrVal) return {};
            const auto matches = Find(uia, window.Get(), TreeScope_Descendants, UIA_NamePropertyId, value);
            VariantClear(&value);
            const int count = Count(matches.Get());
            if (count < 0 || count > 1 || (count == 1 && icon)) {
                std::puts("The shell icon search failed or did not return a unique match.");
                return {};
            }
            if (count == 1) {
                BSTR actual = nullptr;
                if (FAILED(matches->GetElement(0, &icon)) || FAILED(icon->get_CurrentProcessId(&pid)) ||
                    static_cast<DWORD>(pid) != shell || FAILED(icon->get_CurrentName(&actual))) return {};
                const bool exact = actual && std::wstring_view(actual, SysStringLen(actual)) == name;
                SysFreeString(actual);
                if (!exact) return {};
                disconnectedStatus = std::wstring_view(name) == L"SimplySign Desktop\nStatus: not connected";
            }
        }
    }
    if (!icon) {
        std::puts("The SimplySign icon was not found in the shell notification area.");
        return {};
    }

    VARIANT type{};
    type.vt = VT_I4;
    type.lVal = UIA_MenuControlTypeId;
    // Invoke can return before the old popup closes. Do not accept a popup that was already open.
    const auto closedBy = GetTickCount64() + 3000;
    while (Count(Find(uia, root.Get(), TreeScope_Children, UIA_ControlTypePropertyId, type).Get()) != 0) {
        if (GetTickCount64() >= closedBy) return {};
        Sleep(100);
    }
    ComPtr<IUIAutomationElement3> menuSource;
    if (FAILED(icon.As(&menuSource)) || FAILED(menuSource->ShowContextMenu())) {
        std::puts("The shell icon does not open its context menu through UI Automation.");
        return {};
    }
    const auto deadline = GetTickCount64() + 3000;
    do {
        const auto menus = Find(uia, root.Get(), TreeScope_Children, UIA_ControlTypePropertyId, type);
        if (Count(menus.Get()) == 1) {
            ComPtr<IUIAutomationElement> menu;
            UIA_HWND hwnd = nullptr;
            int pid = 0;
            DWORD owner = 0;
            if (SUCCEEDED(menus->GetElement(0, &menu)) && SUCCEEDED(menu->get_CurrentProcessId(&pid)) &&
                SUCCEEDED(menu->get_CurrentNativeWindowHandle(&hwnd)) && hwnd &&
                GetWindowThreadProcessId(static_cast<HWND>(hwnd), &owner) && OwnsMenu(client, pid, owner)) {
                if (disconnectedStatus) std::puts("The shell icon reports Status: not connected (diagnostic only).");
                return menu;
            }
            std::puts("The open menu window does not belong to the verified SimplySign client.");
            return {};
        }
        Sleep(100);
    } while (GetTickCount64() < deadline);
    std::puts("No unique top-level menu window opened for the SimplySign icon.");
    return {};
}

static int CheckMenu(IUIAutomation* uia, int client, bool disconnect) {
    const auto menu = OpenMenu(uia, client);
    if (!menu) return 2;
    VARIANT type{};
    type.vt = VT_I4;
    type.lVal = UIA_MenuItemControlTypeId;
    const auto items = Find(uia, menu.Get(), TreeScope_Descendants, UIA_ControlTypePropertyId, type);
    const int length = Count(items.Get());
    if (length < 0) return 3;
    MenuActions actions;
    ComPtr<IUIAutomationInvokePattern> action;
    for (int i = 0; i < length; ++i) {
        ComPtr<IUIAutomationElement> item;
        int pid = 0;
        BSTR name = nullptr;
        BOOL hidden = TRUE, enabled = FALSE;
        if (FAILED(items->GetElement(i, &item)) || FAILED(item->get_CurrentProcessId(&pid)) || !OwnsItem(client, pid) ||
            FAILED(item->get_CurrentIsOffscreen(&hidden))) return 3;
        if (hidden) continue;
        if (FAILED(item->get_CurrentName(&name))) return 3;
        const bool expected = actions.Observe(name ? std::wstring_view(name, SysStringLen(name)) : L"", disconnect);
        SysFreeString(name);
        if (expected && SUCCEEDED(item->get_CurrentIsEnabled(&enabled)) && enabled &&
            FAILED(item->GetCurrentPatternAs(UIA_InvokePatternId, IID_PPV_ARGS(&action)))) return 3;
    }
    if (!action || !actions.Matches(disconnect)) return 3;
    if (disconnect && FAILED(action->Invoke())) return 4;
    return 0;
}

int wmain(int argc, wchar_t** argv) {
    if (argc != 3) return 1;
    const auto mode = std::wstring_view(argv[1]);
    const int client = _wtoi(argv[2]);
    if (client <= 0 || (mode != L"Disconnect" && mode != L"Confirm")) return 1;
    if (FAILED(CoInitializeEx(nullptr, COINIT_MULTITHREADED))) return 1;
    int result = 1;
    {
        ComPtr<IUIAutomation2> uia;
        if (SUCCEEDED(CoCreateInstance(CLSID_CUIAutomation8, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&uia))) &&
            SUCCEEDED(uia->put_ConnectionTimeout(2000)) && SUCCEEDED(uia->put_TransactionTimeout(2000))) {
            result = CheckMenu(uia.Get(), client, mode == L"Disconnect");
        }
    }
    CoUninitialize();
    return result;
}
