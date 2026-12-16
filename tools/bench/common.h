#pragma once
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d11.h>
#include <dxgi1_2.h>
#include <cstdio>
#include <vector>
#include <algorithm>
#pragma comment(lib, "d3d11.lib")
#pragma comment(lib, "dxgi.lib")
#pragma comment(lib, "user32.lib")
#pragma comment(lib, "gdi32.lib")

template <class T> void SafeRelease(T*& p) { if (p) { p->Release(); p = nullptr; } }

struct Dx {
    ID3D11Device* dev = nullptr;
    ID3D11DeviceContext* ctx = nullptr;
    IDXGIOutput1* out = nullptr;
    IDXGIOutputDuplication* dup = nullptr;
    RECT rect{};
    int W = 0, H = 0;

    // Device on the adapter that owns the output containing the desktop origin (primary monitor).
    bool Init() {
        IDXGIFactory1* f = nullptr;
        if (FAILED(CreateDXGIFactory1(__uuidof(IDXGIFactory1), (void**)&f))) return false;
        IDXGIAdapter1* ad = nullptr;
        for (UINT a = 0; !out && f->EnumAdapters1(a, &ad) != DXGI_ERROR_NOT_FOUND; a++) {
            IDXGIOutput* o = nullptr;
            for (UINT i = 0; ad->EnumOutputs(i, &o) != DXGI_ERROR_NOT_FOUND; i++) {
                DXGI_OUTPUT_DESC d; o->GetDesc(&d);
                if (d.AttachedToDesktop && d.DesktopCoordinates.left <= 0 && d.DesktopCoordinates.top <= 0 &&
                    d.DesktopCoordinates.right > 0 && d.DesktopCoordinates.bottom > 0) {
                    rect = d.DesktopCoordinates;
                    o->QueryInterface(__uuidof(IDXGIOutput1), (void**)&out);
                    D3D_FEATURE_LEVEL fl;
                    D3D11CreateDevice(ad, D3D_DRIVER_TYPE_UNKNOWN, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                      nullptr, 0, D3D11_SDK_VERSION, &dev, &fl, &ctx);
                    o->Release();
                    break;
                }
                o->Release();
            }
            ad->Release();
        }
        f->Release();
        if (!out || !dev) return false;
        W = rect.right - rect.left; H = rect.bottom - rect.top;
        return Reduplicate();
    }

    bool Reduplicate() {
        SafeRelease(dup);
        HRESULT hr = out->DuplicateOutput(dev, &dup);
        if (FAILED(hr)) { printf("DuplicateOutput failed 0x%08lx\n", hr); return false; }
        return true;
    }
};

inline double QpcMs(LONGLONG ticks) {
    static LARGE_INTEGER f = [] { LARGE_INTEGER x; QueryPerformanceFrequency(&x); return x; }();
    return ticks * 1000.0 / f.QuadPart;
}
inline LONGLONG Qpc() { LARGE_INTEGER x; QueryPerformanceCounter(&x); return x.QuadPart; }
