// Hotkey -> first dimmed frame latency, timed with DXGI Desktop Duplication present timestamps.
// Usage: popup_bench.exe <translay.exe> <rounds> [cold | sleep [gap_ms]]
//   hot (default): TransLay keeps its overlay ready between rounds.
//   cold:  every round starts a new TransLay with --show.
//   sleep: TransLay runs with TRANSLAY_SLEEP_MS=3000 and each round waits until the overlay has gone
//          to deep sleep. gap_ms > 0 holds Win+Shift that long before pressing A (like a person does),
//          so the prewarm on Win+Shift can hide part of the rebuild. Time is measured from the A press.
#include "common.h"
#include <string>
#include <tlhelp32.h>

static Dx dx;
static HWND hwnd;
static ID3D11Texture2D* staging;
static const int SP = 8;
static POINT spots[2];
static double lastVal = -1;
static std::string g_exe;
static const int SLEEP_MS = 3000;   // passed to TransLay in sleep mode
static int g_gap = 0;               // sleep mode: ms between Win+Shift down and A down

static void Pump() {
    MSG m;
    while (PeekMessage(&m, nullptr, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessage(&m); }
}

// Returns true when a new desktop image arrived. t = present time in QPC ticks.
static bool Grab(UINT timeoutMs, double& v, LONGLONG& t) {
    DXGI_OUTDUPL_FRAME_INFO fi; IDXGIResource* res = nullptr;
    HRESULT hr = dx.dup->AcquireNextFrame(timeoutMs, &fi, &res);
    if (hr == DXGI_ERROR_WAIT_TIMEOUT) return false;
    if (hr == DXGI_ERROR_ACCESS_LOST) { printf("  [access lost: desktop switch or mode change, re-duplicating]\n"); Sleep(200); dx.Reduplicate(); return false; }
    if (FAILED(hr)) { printf("  [AcquireNextFrame 0x%08lx]\n", hr); Sleep(50); return false; }
    bool image = fi.LastPresentTime.QuadPart != 0;
    if (image) {
        ID3D11Texture2D* tex = nullptr;
        res->QueryInterface(__uuidof(ID3D11Texture2D), (void**)&tex);
        if (!staging) {
            D3D11_TEXTURE2D_DESC d; tex->GetDesc(&d);
            d.Width = SP * 2; d.Height = SP; d.MipLevels = 1; d.ArraySize = 1; d.Usage = D3D11_USAGE_STAGING;
            d.BindFlags = 0; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ; d.MiscFlags = 0;
            dx.dev->CreateTexture2D(&d, nullptr, &staging);
        }
        for (int i = 0; i < 2; i++) {
            D3D11_BOX b{ (UINT)spots[i].x, (UINT)spots[i].y, 0, (UINT)spots[i].x + SP, (UINT)spots[i].y + SP, 1 };
            dx.ctx->CopySubresourceRegion(staging, 0, i * SP, 0, 0, tex, 0, &b);
        }
        D3D11_MAPPED_SUBRESOURCE m;
        dx.ctx->Map(staging, 0, D3D11_MAP_READ, 0, &m);
        double sum = 0;
        for (int y = 0; y < SP; y++) {
            const BYTE* row = (const BYTE*)m.pData + y * m.RowPitch;
            for (int x = 0; x < SP * 2; x++) sum += (row[x * 4] + row[x * 4 + 1] + row[x * 4 + 2]) / 3.0;
        }
        dx.ctx->Unmap(staging, 0);
        tex->Release();
        v = sum / (SP * SP * 2); t = fi.LastPresentTime.QuadPart; lastVal = v;
    }
    res->Release();
    dx.dup->ReleaseFrame();
    return image;
}

static void Drain(int ms) {
    LONGLONG end = Qpc() + (LONGLONG)(ms / QpcMs(1));
    double v; LONGLONG t;
    while (Qpc() < end) { Pump(); Grab(15, v, t); }
}

static void Send(std::initializer_list<std::pair<WORD, bool>> keys) {
    std::vector<INPUT> in;
    auto add = [&](WORD vk, bool ext, bool up) {
        INPUT i{}; i.type = INPUT_KEYBOARD; i.ki.wVk = vk; i.ki.wScan = (WORD)MapVirtualKey(vk, MAPVK_VK_TO_VSC);
        i.ki.dwFlags = (ext ? KEYEVENTF_EXTENDEDKEY : 0) | (up ? KEYEVENTF_KEYUP : 0); in.push_back(i);
    };
    for (auto& k : keys) add(k.first, k.second, false);
    for (auto it = keys.end(); it != keys.begin();) { --it; add(it->first, it->second, true); }
    UINT n = SendInput((UINT)in.size(), in.data(), sizeof(INPUT));
    if (n != in.size()) printf("  [SendInput sent %u/%zu, err %lu]\n", n, in.size(), GetLastError());
}

// One key event (down or up), for sequences with a pause in between.
static void SendKey(WORD vk, bool ext, bool up) {
    INPUT i{}; i.type = INPUT_KEYBOARD; i.ki.wVk = vk; i.ki.wScan = (WORD)MapVirtualKey(vk, MAPVK_VK_TO_VSC);
    i.ki.dwFlags = (ext ? KEYEVENTF_EXTENDEDKEY : 0) | (up ? KEYEVENTF_KEYUP : 0);
    if (SendInput(1, &i, sizeof(INPUT)) != 1) printf("  [SendInput failed, err %lu]\n", GetLastError());
}

struct Result { std::string mode; double first, settled, fin; bool ok; };

static std::string FgName() {
    HWND f = GetForegroundWindow(); char cls[128] = "", title[128] = "";
    if (!f) return "(none)";
    GetClassNameA(f, cls, 128); GetWindowTextA(f, title, 128);
    return std::string(cls) + " \"" + title + "\"";
}

// tray.rs: ID_EXIT = 2, delivered as WM_COMMAND to TransLay.Main.
static void RequestExit() {
    HWND w = FindWindowA("TransLay.Main", "TransLay");
    if (w) PostMessageA(w, WM_COMMAND, 2, 0);
}

static int ForApp(bool kill) {
    int n = 0;
    HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snap == INVALID_HANDLE_VALUE) return 0;
    PROCESSENTRY32W pe{}; pe.dwSize = sizeof pe;
    for (BOOL ok = Process32FirstW(snap, &pe); ok; ok = Process32NextW(snap, &pe)) {
        if (_wcsicmp(pe.szExeFile, L"translay.exe") != 0) continue;
        n++;
        if (kill) {
            HANDLE h = OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, FALSE, pe.th32ProcessID);
            if (h) { TerminateProcess(h, 1); WaitForSingleObject(h, 3000); CloseHandle(h); }
            else printf("  [cannot open translay pid %lu: %lu]\n", pe.th32ProcessID, GetLastError());
        }
    }
    CloseHandle(snap);
    return n;
}

static void StopSpawned(PROCESS_INFORMATION& pi) {
    RequestExit();
    if (!pi.hProcess) return;
    if (WaitForSingleObject(pi.hProcess, 3000) != WAIT_OBJECT_0) {
        printf("  [TransLay did not exit, terminating]\n");
        TerminateProcess(pi.hProcess, 1);
        WaitForSingleObject(pi.hProcess, 2000);
    }
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    pi.hProcess = nullptr;
    pi.hThread = nullptr;
}

static void EnsureStopped() {
    if (!FindWindowA("TransLay.Main", "TransLay") && ForApp(false) == 0) return;
    printf("  [TransLay still running, asking it to exit]\n");
    RequestExit();
    LONGLONG end = Qpc() + (LONGLONG)(3000 / QpcMs(1));
    while (Qpc() < end && (FindWindowA("TransLay.Main", "TransLay") || ForApp(false) != 0)) Sleep(50);
    if (ForApp(false) != 0) ForApp(true);
}

static HWND WaitMain(const PROCESS_INFORMATION& pi, int ms) {
    LONGLONG end = Qpc() + (LONGLONG)(ms / QpcMs(1));
    for (;;) {
        if (pi.hProcess && WaitForSingleObject(pi.hProcess, 0) == WAIT_OBJECT_0) return nullptr;
        HWND h = FindWindowA("TransLay.Main", "TransLay");
        if (h) return h;
        if (Qpc() >= end) return nullptr;
        Sleep(20);
    }
}

static Result Trial(const std::string& mode) {
    SetForegroundWindow(hwnd);
    if (mode == "cold") EnsureStopped();
    // Cursor selects which screen TransLay activates; measure that screen.
    SetCursorPos((dx.rect.left + dx.rect.right) / 2, (dx.rect.top + dx.rect.bottom) / 2);
    // sleep mode: the overlay was hidden at the end of the previous round; wait past the sleep timer
    Drain(mode == "sleep" ? SLEEP_MS + 2000 : 700);
    if (GetForegroundWindow() != hwnd) printf("  [foreground is not the white window: %s]\n", FgName().c_str());
    std::string cmd;
    STARTUPINFOA si{};
    if (mode == "cold") { cmd = "\"" + g_exe + "\" --show"; si.cb = sizeof si; }
    double base = lastVal;
    PROCESS_INFORMATION pi{};
    bool gapped = mode == "sleep" && g_gap > 0;
    if (gapped) {
        SendKey(VK_LWIN, true, false);
        SendKey(VK_SHIFT, false, false);
        Sleep(g_gap);
    }
    LONGLONG t0 = Qpc();
    if (mode == "cold") {
        if (!CreateProcessA(nullptr, &cmd[0], nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &pi))
            printf("  [CreateProcess failed %lu]\n", GetLastError());
    }
    else if (gapped) {
        SendKey('A', false, false);
        SendKey('A', false, true);
        SendKey(VK_SHIFT, false, true);
        SendKey(VK_LWIN, true, true);
    }
    else Send({ {VK_LWIN, true}, {VK_SHIFT, false}, {'A', false} });
    std::vector<std::pair<double, double>> s;
    double first = -1;
    while (QpcMs(Qpc() - t0) < 6000) {
        Pump();
        double v; LONGLONG t;
        if (!Grab(20, v, t)) { if (first >= 0 && QpcMs(Qpc() - t0) - first > 800) break; continue; }
        double ms = QpcMs(t - t0);
        s.push_back({ ms, v });
        if (first < 0 && base - v > 10) first = ms;
        if (first >= 0 && ms - first > 800) break;
    }
    Result r{ mode, first, -1, s.empty() ? base : s.back().second, first >= 0 };
    if (r.ok) for (int k = (int)s.size() - 1; k >= 0 && fabs(s[k].second - r.fin) <= 3; k--) r.settled = s[k].first;
    printf("%-5s base=%3.0f first=%7.1fms settled=%7.1fms final=%3.0f frames=%zu\n", mode.c_str(), base, first, r.settled, r.fin, s.size());
    fflush(stdout);
    Send({ {VK_ESCAPE, false} });
    LONGLONG tw = Qpc();
    while (QpcMs(Qpc() - tw) < 3000 && lastVal < base - 10) { Pump(); double v; LONGLONG t; Grab(20, v, t); }
    Drain(1500);
    if (pi.hProcess) StopSpawned(pi);
    return r;
}

static void Stats(const std::vector<Result>& rs, const char* mode) {
    std::vector<double> f, s; int miss = 0;
    for (auto& r : rs) if (r.mode == mode) { if (r.ok) { f.push_back(r.first); s.push_back(r.settled); } else miss++; }
    auto show = [](const char* name, std::vector<double> v) {
        if (v.empty()) { printf("  %s: no data\n", name); return; }
        std::sort(v.begin(), v.end());
        auto q = [&](double p) { return v[std::min(v.size() - 1, (size_t)(p * (v.size() - 1) + 0.5))]; };
        printf("  %s: median %.1f  p90 %.1f  min %.1f  max %.1f ms\n", name, q(0.5), q(0.9), v.front(), v.back());
    };
    printf("%s: %zu ok, %d missed\n", mode, f.size(), miss);
    show("first change   ", f);
    show("fully displayed", s);
}

static LRESULT CALLBACK Proc(HWND h, UINT m, WPARAM w, LPARAM l) { return DefWindowProc(h, m, w, l); }

static BOOL CALLBACK CountMonProc(HMONITOR, HDC, LPRECT, LPARAM lp) {
    *reinterpret_cast<int*>(lp) += 1;
    return TRUE;
}

static int MonitorCount() {
    int n = 0;
    EnumDisplayMonitors(nullptr, nullptr, CountMonProc, reinterpret_cast<LPARAM>(&n));
    return n;
}

// 0 = idle for 20s, 2 = still active after 60s, 1 = GetLastInputInfo failed.
static int WaitIdle() {
    LASTINPUTINFO li{};
    li.cbSize = sizeof li;
    DWORD start = GetTickCount();
    for (;;) {
        if (!GetLastInputInfo(&li)) {
            printf("GetLastInputInfo failed %lu\n", GetLastError());
            fflush(stdout);
            return 1;
        }
        DWORD now = GetTickCount();
        if (now - li.dwTime >= 20000) return 0;
        if (now - start >= 60000) {
            printf("SKIP user is using the computer\n");
            fflush(stdout);
            return 2;
        }
        DWORD left = 60000 - (now - start);
        Sleep(left < 1000 ? left : 1000);
    }
}

int main(int argc, char** argv) {
    if (argc < 3) { printf("usage: popup_bench.exe <translay.exe> <rounds> [cold | sleep [gap_ms]]\n"); return 1; }
    char full[MAX_PATH];
    DWORD nn = GetFullPathNameA(argv[1], MAX_PATH, full, nullptr);
    if (nn == 0 || nn >= MAX_PATH) { printf("bad path\n"); return 1; }
    g_exe = full;
    if (GetFileAttributesA(g_exe.c_str()) == INVALID_FILE_ATTRIBUTES) {
        printf("exe not found: %s\n", g_exe.c_str());
        return 1;
    }
    int rounds = atoi(argv[2]);
    bool cold = argc > 3 && std::string(argv[3]) == "cold";
    bool sleepMode = argc > 3 && std::string(argv[3]) == "sleep";
    if (sleepMode && argc > 4) g_gap = atoi(argv[4]);
    if (sleepMode) {
        // inherited by the TransLay process started below
        SetEnvironmentVariableA("TRANSLAY_SLEEP_MS", std::to_string(SLEEP_MS).c_str());
    }

    int idle = WaitIdle();
    if (idle != 0) return idle;

    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    if (FindWindowA("TransLay.Main", "TransLay") || ForApp(false)) {
        printf("stopping TransLay that was already running\n");
        EnsureStopped();
    }
    if (!dx.Init()) { printf("DXGI init failed\n"); return 1; }
    spots[0] = { dx.W / 4, dx.H / 2 }; spots[1] = { dx.W * 3 / 4, dx.H / 2 };
    DEVMODEA dm{}; dm.dmSize = sizeof dm; EnumDisplaySettingsA(nullptr, ENUM_CURRENT_SETTINGS, &dm);
    printf("measured monitor (%d,%d)-(%d,%d), %d monitor(s)\n",
           (int)dx.rect.left, (int)dx.rect.top, (int)dx.rect.right, (int)dx.rect.bottom, MonitorCount());
    printf("output %dx%d @ %luHz, rounds=%d%s", dx.W, dx.H, dm.dmDisplayFrequency, rounds, cold ? " cold" : "");
    if (sleepMode) printf(" sleep (TRANSLAY_SLEEP_MS=%d, gap %d ms)", SLEEP_MS, g_gap);
    printf("\n");
    fflush(stdout);

    WNDCLASSA wc{}; wc.lpfnWndProc = Proc; wc.hInstance = GetModuleHandle(nullptr);
    wc.hbrBackground = (HBRUSH)GetStockObject(WHITE_BRUSH); wc.lpszClassName = "SnipBenchWhite";
    wc.hCursor = LoadCursor(nullptr, IDC_ARROW);
    RegisterClassA(&wc);
    hwnd = CreateWindowExA(WS_EX_TOOLWINDOW, wc.lpszClassName, "SnipBench", WS_POPUP | WS_VISIBLE,
        dx.rect.left, dx.rect.top, dx.W, dx.H, nullptr, nullptr, wc.hInstance, nullptr);
    SetForegroundWindow(hwnd);
    Drain(1500);

    PROCESS_INFORMATION app{};
    if (!cold) {
        std::string cmd = "\"" + g_exe + "\"";
        STARTUPINFOA si{}; si.cb = sizeof si;
        if (!CreateProcessA(nullptr, &cmd[0], nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &app)) {
            printf("CreateProcess failed %lu\n", GetLastError());
            DestroyWindow(hwnd);
            return 1;
        }
        if (!WaitMain(app, 10000)) {
            printf("main window not found\n");
            if (app.hProcess && WaitForSingleObject(app.hProcess, 0) != WAIT_OBJECT_0) StopSpawned(app);
            else if (app.hProcess) { CloseHandle(app.hProcess); CloseHandle(app.hThread); }
            DestroyWindow(hwnd);
            return 1;
        }
        Sleep(1000);
    }

    const char* mode = cold ? "cold" : sleepMode ? "sleep" : "hot";
    std::vector<Result> rs;
    for (int i = 0; i < rounds; i++) {
        printf("round %2d: ", i + 1);
        rs.push_back(Trial(mode));
    }
    printf("\n=== SUMMARY (ms from trigger to DWM present of first dimmed frame) ===\n");
    Stats(rs, mode);
    if (app.hProcess) StopSpawned(app);
    if (cold) EnsureStopped();
    DestroyWindow(hwnd);
    if (ForApp(false)) { printf("leftover TransLay, terminating\n"); ForApp(true); }
    return 0;
}
