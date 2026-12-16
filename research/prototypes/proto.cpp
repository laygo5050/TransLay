// Resident screenshot overlay prototype: everything (D3D device, desktop duplication, swap chain, shaders,
// window) is created at startup. Ctrl+Alt+Shift+Q grabs the current desktop frame, draws it dimmed and shows
// the window. Esc or 1.5 s hides it. Exits by itself after 10 minutes.
#include "common.h"
#include <d3dcompiler.h>
#pragma comment(lib, "d3dcompiler.lib")

static Dx dx;
static HWND hwnd;
static IDXGISwapChain1* sc;
static ID3D11RenderTargetView* rtv;
static ID3D11Texture2D* shot;
static ID3D11ShaderResourceView* srv;
static ID3D11VertexShader* vs;
static ID3D11PixelShader* ps;
static ID3D11SamplerState* samp;

static const char* kShader = R"(
Texture2D tex : register(t0); SamplerState s : register(s0);
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD; };
V vs(uint id : SV_VertexID) { V o; o.uv = float2((id << 1) & 2, id & 2); o.pos = float4(o.uv * float2(2, -2) + float2(-1, 1), 0, 1); return o; }
float4 ps(V i) : SV_Target { return float4(tex.Sample(s, i.uv).rgb * 0.57, 1); }
)";

static bool GrabDesktop(UINT timeoutMs = 0) {
    DXGI_OUTDUPL_FRAME_INFO fi; IDXGIResource* res = nullptr;
    HRESULT hr = dx.dup->AcquireNextFrame(timeoutMs, &fi, &res);
    if (hr == DXGI_ERROR_WAIT_TIMEOUT) return true;  // nothing changed since last grab: keep previous image
    if (hr == DXGI_ERROR_ACCESS_LOST) { dx.Reduplicate(); hr = dx.dup->AcquireNextFrame(100, &fi, &res); }
    if (FAILED(hr)) return false;
    ID3D11Texture2D* tex = nullptr;
    res->QueryInterface(__uuidof(ID3D11Texture2D), (void**)&tex);
    if (!shot) {
        D3D11_TEXTURE2D_DESC d; tex->GetDesc(&d);
        d.Usage = D3D11_USAGE_DEFAULT; d.BindFlags = D3D11_BIND_SHADER_RESOURCE; d.CPUAccessFlags = 0; d.MiscFlags = 0;
        dx.dev->CreateTexture2D(&d, nullptr, &shot);
        dx.dev->CreateShaderResourceView(shot, nullptr, &srv);
    }
    dx.ctx->CopyResource(shot, tex);
    tex->Release(); res->Release();
    dx.dup->ReleaseFrame();
    return true;
}

static void Render() {
    D3D11_VIEWPORT vp{ 0, 0, (float)dx.W, (float)dx.H, 0, 1 };
    dx.ctx->OMSetRenderTargets(1, &rtv, nullptr);
    dx.ctx->RSSetViewports(1, &vp);
    dx.ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    dx.ctx->VSSetShader(vs, nullptr, 0);
    dx.ctx->PSSetShader(ps, nullptr, 0);
    dx.ctx->PSSetShaderResources(0, 1, &srv);
    dx.ctx->PSSetSamplers(0, 1, &samp);
    dx.ctx->Draw(3, 0);
    sc->Present(0, 0);
}

static void HideOverlay() { KillTimer(hwnd, 1); ShowWindow(hwnd, SW_HIDE); }

static LRESULT CALLBACK Proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    switch (m) {
    case WM_HOTKEY: {
        LONGLONG t0 = Qpc();
        bool ok = GrabDesktop();
        LONGLONG t1 = Qpc();
        ShowWindow(h, SW_SHOW);
        SetForegroundWindow(h);
        LONGLONG t2 = Qpc();
        Render();
        LONGLONG t3 = Qpc();
        printf("hotkey: grab %.2fms  show %.2fms  render+present %.2fms  total %.2fms %s\n",
            QpcMs(t1 - t0), QpcMs(t2 - t1), QpcMs(t3 - t2), QpcMs(t3 - t0), ok ? "" : "(grab failed)");
        fflush(stdout);
        SetTimer(h, 1, 1500, nullptr);
        return 0;
    }
    case WM_KEYDOWN: if (w == VK_ESCAPE) HideOverlay(); return 0;
    case WM_TIMER: if (w == 1) HideOverlay(); else if (w == 2) PostQuitMessage(0); return 0;
    case WM_ERASEBKGND: return 1;
    }
    return DefWindowProc(h, m, w, l);
}

int main(int, char**) {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    LONGLONG s0 = Qpc();
    if (!dx.Init()) { printf("DXGI init failed\n"); return 1; }

    WNDCLASSA wc{}; wc.lpfnWndProc = Proc; wc.hInstance = GetModuleHandle(nullptr);
    wc.lpszClassName = "SnipProto"; wc.hCursor = LoadCursor(nullptr, IDC_CROSS);
    RegisterClassA(&wc);
    hwnd = CreateWindowExA(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, wc.lpszClassName, "SnipProto", WS_POPUP,
        dx.rect.left, dx.rect.top, dx.W, dx.H, nullptr, nullptr, wc.hInstance, nullptr);

    IDXGIDevice* dd; dx.dev->QueryInterface(__uuidof(IDXGIDevice), (void**)&dd);
    IDXGIAdapter* ad; dd->GetAdapter(&ad);
    IDXGIFactory2* f; ad->GetParent(__uuidof(IDXGIFactory2), (void**)&f);
    DXGI_SWAP_CHAIN_DESC1 sd{}; sd.Width = dx.W; sd.Height = dx.H; sd.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    sd.SampleDesc.Count = 1; sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT; sd.BufferCount = 2;
    sd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    HRESULT hr = f->CreateSwapChainForHwnd(dx.dev, hwnd, &sd, nullptr, nullptr, &sc);
    if (FAILED(hr)) { printf("swap chain failed 0x%08lx\n", hr); return 1; }
    f->MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
    ID3D11Texture2D* bb; sc->GetBuffer(0, __uuidof(ID3D11Texture2D), (void**)&bb);
    dx.dev->CreateRenderTargetView(bb, nullptr, &rtv); bb->Release();
    f->Release(); ad->Release(); dd->Release();

    ID3DBlob *vb, *pb, *err;
    if (FAILED(D3DCompile(kShader, strlen(kShader), nullptr, nullptr, nullptr, "vs", "vs_4_0", 0, 0, &vb, &err)) ||
        FAILED(D3DCompile(kShader, strlen(kShader), nullptr, nullptr, nullptr, "ps", "ps_4_0", 0, 0, &pb, &err))) {
        printf("shader: %s\n", (char*)err->GetBufferPointer()); return 1;
    }
    dx.dev->CreateVertexShader(vb->GetBufferPointer(), vb->GetBufferSize(), nullptr, &vs);
    dx.dev->CreatePixelShader(pb->GetBufferPointer(), pb->GetBufferSize(), nullptr, &ps);
    D3D11_SAMPLER_DESC smp{}; smp.Filter = D3D11_FILTER_MIN_MAG_MIP_POINT;
    smp.AddressU = smp.AddressV = smp.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
    dx.dev->CreateSamplerState(&smp, &samp);

    // Warm up: grab one frame and render it while the window stays hidden.
    for (int i = 0; i < 20 && !shot; i++) GrabDesktop(100);
    if (shot) Render();

    BOOL reg = RegisterHotKey(hwnd, 1, MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 'Q');
    SetTimer(hwnd, 2, 600000, nullptr);
    printf("ready in %.1fms, hotkey registered: %d, %dx%d\n", QpcMs(Qpc() - s0), reg, dx.W, dx.H);
    fflush(stdout);
    if (strstr(GetCommandLineA(), "--show")) PostMessage(hwnd, WM_HOTKEY, 1, 0);  // cold start: show as soon as ready
    MSG m;
    while (GetMessage(&m, nullptr, 0, 0)) { TranslateMessage(&m); DispatchMessage(&m); }
    return 0;
}
