// Catches Win+Shift+A with a low-level keyboard hook (works even when the combo is reserved by the shell).
// Swallows the A press and sends a no-op key so releasing Win does not open the Start menu. Runs 120 s.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <cstdio>
#pragma comment(lib, "user32.lib")

static int hits = 0;
static bool swallowUp = false;
static LARGE_INTEGER f, t0;

static bool Down(int vk) { return (GetAsyncKeyState(vk) & 0x8000) != 0; }

static LRESULT CALLBACK Hook(int code, WPARAM w, LPARAM l) {
    if (code == HC_ACTION) {
        auto k = (KBDLLHOOKSTRUCT*)l;
        bool down = w == WM_KEYDOWN || w == WM_SYSKEYDOWN;
        if (!(k->flags & LLKHF_INJECTED) && k->vkCode == 'A') {
            if (down && (Down(VK_LWIN) || Down(VK_RWIN)) && Down(VK_SHIFT) && !Down(VK_CONTROL) && !Down(VK_MENU)) {
                LARGE_INTEGER now; QueryPerformanceCounter(&now);
                printf("caught Win+Shift+A #%d at %.1fs\n", ++hits, (now.QuadPart - t0.QuadPart) / (double)f.QuadPart);
                fflush(stdout);
                INPUT in[2] = {};
                in[0].type = in[1].type = INPUT_KEYBOARD;
                in[0].ki.wVk = in[1].ki.wVk = 0xE8;  // unassigned VK: stops Win key-up from opening Start
                in[1].ki.dwFlags = KEYEVENTF_KEYUP;
                SendInput(2, in, sizeof(INPUT));
                swallowUp = true;
                return 1;
            }
            if (!down && swallowUp) { swallowUp = false; return 1; }
        }
    }
    return CallNextHookEx(nullptr, code, w, l);
}

int main() {
    QueryPerformanceFrequency(&f); QueryPerformanceCounter(&t0);
    HHOOK h = SetWindowsHookExW(WH_KEYBOARD_LL, Hook, GetModuleHandleW(nullptr), 0);
    if (!h) { printf("hook failed %lu\n", GetLastError()); return 1; }
    printf("hook installed, press Win+Shift+A now (120 s)...\n"); fflush(stdout);
    SetTimer(nullptr, 1, 120000, nullptr);
    MSG m;
    while (GetMessageW(&m, nullptr, 0, 0)) { if (m.message == WM_TIMER) break; DispatchMessageW(&m); }
    UnhookWindowsHookEx(h);
    printf("done: caught %d time(s)\n", hits);
    return 0;
}
