// Developer-only, unbundled Windows.Graphics.Capture experiment. The exact
// app-created synthetic HWND is the only possible target. No input HWND,
// display selection, browser, file, network, microphone, encode or IPC.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d11.h>
#include <dxgi1_2.h>
#include <wtsapi32.h>
#include <windows.graphics.capture.interop.h>
#include <windows.graphics.directx.direct3d11.interop.h>
#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Foundation.Metadata.h>
#include <winrt/Windows.Graphics.h>
#include <winrt/Windows.Graphics.Capture.h>
#include <winrt/Windows.Graphics.DirectX.h>
#include <winrt/Windows.Graphics.DirectX.Direct3D11.h>
#include <atomic>
#include <cwchar>
#include <memory>
#include <iterator>
#include <utility>
#include "owned_capture_policy.hpp"

namespace {
using namespace winrt;
using namespace winrt::Windows::Graphics;
using namespace winrt::Windows::Graphics::Capture;
using namespace winrt::Windows::Graphics::DirectX;
using namespace winrt::Windows::Graphics::DirectX::Direct3D11;
using namespace owned_capture;
constexpr wchar_t fixture_class[] = L"MP_OwnedFixture_20261229";
constexpr wchar_t preview_class[] = L"MP_OwnedPreview_20261229";
constexpr wchar_t fixture_title[] = L"Movie Party: owned synthetic window";
constexpr UINT_PTR tick_id = 1;
constexpr int start_id = 101, stop_id = 102;

class Experiment {
    HINSTANCE instance_;
    HWND fixture_{}, preview_{}, start_button_{}, stop_button_{};
    bool attempted_{false}, registered_{false}, stopping_{false};
    Gate gate_;
    Dimensions captured_{};
    GraphicsCaptureItem item_{nullptr};
    Direct3D11CaptureFramePool pool_{nullptr};
    GraphicsCaptureSession session_{nullptr};
    IDirect3DDevice winrt_device_{nullptr};
    winrt::event_token closed_token_{};
    bool closed_registered_{false};
    std::shared_ptr<std::atomic_bool> closed_;
    winrt::com_ptr<ID3D11Device> device_;
    winrt::com_ptr<ID3D11DeviceContext> context_;
    winrt::com_ptr<IDXGISwapChain1> swap_;
    const wchar_t* status_{L"Disabled until you confirm this exact fixture."};
    std::uint64_t started_at_{};
    unsigned presentations_{};

    bool source_exact() const {
        if (!fixture_ || !IsWindow(fixture_)) return false;
        DWORD pid{};
        wchar_t cls[80]{};
        const bool class_ok = GetClassNameW(fixture_, cls, static_cast<int>(std::size(cls))) > 0
            && std::wcscmp(cls, fixture_class) == 0;
        GetWindowThreadProcessId(fixture_, &pid);
        return exact_owned({
            reinterpret_cast<std::uintptr_t>(fixture_),
            reinterpret_cast<std::uintptr_t>(GetAncestor(fixture_, GA_ROOT)),
            static_cast<std::uint32_t>(GetCurrentProcessId()), static_cast<std::uint32_t>(pid),
            class_ok && GetWindowLongPtrW(fixture_, GWLP_USERDATA) == reinterpret_cast<LONG_PTR>(this),
            IsWindowVisible(fixture_) != FALSE && IsIconic(fixture_) == FALSE
        });
    }
    bool preview_exact(bool require_visible = true) const {
        if (!preview_ || !IsWindow(preview_)) return false;
        RECT rect{};
        return (!require_visible || (IsWindowVisible(preview_) && !IsIconic(preview_)))
            && GetWindowLongPtrW(preview_, GWLP_USERDATA) == reinterpret_cast<LONG_PTR>(this)
            && GetClientRect(preview_, &rect)
            && rect.right == captured_.width && rect.bottom == captured_.height;
    }
    static RECT window_rect(int width, int height, DWORD style, UINT dpi) {
        RECT result{0, 0, width, height};
        if (!AdjustWindowRectExForDpi(&result, style, FALSE, 0, dpi)) throw winrt::hresult_error(E_FAIL);
        return result;
    }

    void paint_fixture(HWND hwnd) const {
        PAINTSTRUCT paint{};
        HDC dc = BeginPaint(hwnd, &paint);
        RECT rect{};
        GetClientRect(hwnd, &rect);
        HBRUSH background = CreateSolidBrush(RGB(18, 31, 47));
        FillRect(dc, &rect, background);
        DeleteObject(background);
        // Only generated moving color blocks; no screen content or source
        // supplied by a file, URL or another process.
        const int offset = static_cast<int>((GetTickCount64() / 30) % 270);
        RECT block{24 + offset, 72, 128 + offset, 170};
        HBRUSH signal = CreateSolidBrush(RGB(61, 189, 183));
        FillRect(dc, &block, signal);
        DeleteObject(signal);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, RGB(235, 240, 250));
        constexpr wchar_t label[] = L"OWNED SYNTHETIC ONLY";
        TextOutW(dc, 18, 20, label, static_cast<int>(std::size(label) - 1));
        TextOutW(dc, 18, 210, status_, static_cast<int>(std::wcslen(status_)));
        EndPaint(hwnd, &paint);
    }

    void stop(const wchar_t* why) noexcept {
        if (stopping_) return;
        stopping_ = true;
        gate_.retire();
        status_ = why;
        // Blank/hide the owned preview before release, even if the OS refuses
        // to close a capture resource. No reacquire or alternate API.
        if (preview_) ShowWindow(preview_, SW_HIDE);
        if (session_) {
            try { session_.Close(); } catch (...) { status_ = L"Stopped display; quit to retire OS session."; }
            session_ = nullptr;
        }
        if (pool_) {
            try { pool_.Close(); } catch (...) { status_ = L"Stopped display; quit to retire OS pool."; }
            pool_ = nullptr;
        }
        if (item_ && closed_registered_) {
            try { item_.Closed(closed_token_); } catch (...) {}
            closed_registered_ = false;
        }
        item_ = nullptr;
        closed_.reset();
        if (context_) { context_->ClearState(); context_->Flush(); }
        swap_ = nullptr;
        context_ = nullptr;
        device_ = nullptr;
        winrt_device_ = nullptr;
        const HWND old_preview = preview_;
        preview_ = nullptr;
        if (old_preview && IsWindow(old_preview)) DestroyWindow(old_preview);
        if (stop_button_) EnableWindow(stop_button_, FALSE);
        if (fixture_) InvalidateRect(fixture_, nullptr, FALSE);
        stopping_ = false;
    }

    void prepare_gpu() {
        D3D_FEATURE_LEVEL level{};
        winrt::check_hresult(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE,
            nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION,
            device_.put(), &level, context_.put()));
        auto dxgi = device_.as<IDXGIDevice>();
        winrt::com_ptr<::IInspectable> wrapped;
        winrt::check_hresult(CreateDirect3D11DeviceFromDXGIDevice(dxgi.get(), wrapped.put()));
        winrt_device_ = wrapped.as<IDirect3DDevice>();

        winrt::com_ptr<IDXGIAdapter> adapter;
        winrt::check_hresult(dxgi->GetAdapter(adapter.put()));
        winrt::com_ptr<IDXGIFactory2> factory;
        winrt::check_hresult(adapter->GetParent(__uuidof(IDXGIFactory2), factory.put_void()));
        DXGI_SWAP_CHAIN_DESC1 description{};
        description.Width = static_cast<UINT>(captured_.width);
        description.Height = static_cast<UINT>(captured_.height);
        description.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        description.SampleDesc.Count = 1;
        description.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        description.BufferCount = 2;
        description.Scaling = DXGI_SCALING_STRETCH;
        description.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
        description.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
        winrt::check_hresult(factory->CreateSwapChainForHwnd(device_.get(), preview_,
            &description, nullptr, nullptr, swap_.put()));
        winrt::check_hresult(factory->MakeWindowAssociation(preview_, DXGI_MWA_NO_ALT_ENTER));
    }

    void start() {
        if (attempted_) return;
        attempted_ = true;
        EnableWindow(start_button_, FALSE);
        // This user-owned helper contains exactly one synthetic source. A
        // native Yes/No dialog names it; nothing is captured while it is open.
        const bool accepted = MessageBoxW(fixture_,
            L"Show only this app-created synthetic window in a local preview for up to 30 seconds? "
            L"No real website, other window, display, microphone or recording is selected.",
            L"Owned window capture consent", MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) == IDYES;
        if (!accepted || !registered_ || !source_exact()) {
            stop(L"Cancelled or exact fixture unavailable. Quit to retry.");
            return;
        }
        try {
            if (!GraphicsCaptureSession::IsSupported()) throw winrt::hresult_error(E_NOTIMPL);
            // Desktop interop's documented single-HWND creation is used
            // only for the process-created fixture. No raw user/window
            // handle, picker display-name inference, monitor or fallback.
            auto interop = winrt::get_activation_factory<GraphicsCaptureItem, IGraphicsCaptureItemInterop>();
            if (!source_exact()) throw winrt::hresult_error(E_ACCESSDENIED);
            winrt::check_hresult(interop->CreateForWindow(fixture_,
                winrt::guid_of<GraphicsCaptureItem>(), winrt::put_abi(item_)));
            const SizeInt32 size = item_.Size();
            captured_ = Dimensions{size.Width, size.Height};
            if (!bounded(captured_) || !source_exact()) throw winrt::hresult_error(E_ACCESSDENIED);

            constexpr DWORD style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            const RECT r = window_rect(captured_.width, captured_.height, style, GetDpiForWindow(fixture_));
            preview_ = CreateWindowExW(0, preview_class, L"Owned local preview (Stop in fixture)",
                style, CW_USEDEFAULT, CW_USEDEFAULT, r.right-r.left, r.bottom-r.top,
                nullptr, nullptr, instance_, this);
            // The fresh preview has no prior content. Validate its client
            // dimensions before device creation; it starts visibly black
            // so the swap-chain can actually present instead of occluding
            // a hidden window forever.
            if (!preview_exact(false)) throw winrt::hresult_error(E_FAIL);
            prepare_gpu();
            closed_ = std::make_shared<std::atomic_bool>(false);
            const auto closed = closed_;
            closed_token_ = item_.Closed([closed](auto&&, auto&&) { closed->store(true, std::memory_order_release); });
            closed_registered_ = true;
            pool_ = Direct3D11CaptureFramePool::CreateFreeThreaded(winrt_device_,
                DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size);
            session_ = pool_.CreateCaptureSession(item_);
            // Retain the OS's normal visible capture indicator. No audio
            // or borderless/privileged capture properties are requested.
            if (!winrt::Windows::Foundation::Metadata::ApiInformation::IsPropertyPresent(
                L"Windows.Graphics.Capture.GraphicsCaptureSession", L"IsCursorCaptureEnabled"))
                throw winrt::hresult_error(E_NOTIMPL);
            session_.IsCursorCaptureEnabled(false);
            started_at_ = GetTickCount64();
            if (!gate_.begin(accepted, source_exact(), captured_, started_at_))
                throw winrt::hresult_error(E_ACCESSDENIED);
            ShowWindow(preview_, SW_SHOWNOACTIVATE);
            InvalidateRect(preview_, nullptr, TRUE);
            UpdateWindow(preview_);
            if (!preview_exact() || !source_exact()) throw winrt::hresult_error(E_ACCESSDENIED);
            session_.StartCapture();
            EnableWindow(stop_button_, TRUE);
            status_ = L"Starting owned local preview only.";
        } catch (...) {
            stop(L"Owned capture unavailable; no fallback or retry.");
        }
    }

    void poll() {
        if (!gate_.active()) return;
        const auto now = GetTickCount64();
        if (!gate_.tick(source_exact() && closed_ && !closed_->load(std::memory_order_acquire),
                preview_exact(), now)) {
            stop(L"Preview retired: source/window changed or deadline.");
            return;
        }
        try {
            // Free-threaded pool owns at most two queued frames. Poll on the
            // single UI/GPU owner; drain at most two, release older sample.
            Direct3D11CaptureFrame frame{nullptr};
            for (int i = 0; i < 2; ++i) {
                auto next = pool_.TryGetNextFrame();
                if (!next) break;
                if (frame) frame.Close();
                frame = std::move(next);
            }
            if (!frame) return;
            const SizeInt32 content = frame.ContentSize();
            const auto timestamp = frame.SystemRelativeTime().count();
            if (!gate_.frame({content.Width, content.Height}, timestamp)) {
                frame.Close();
                if (!gate_.active()) stop(L"Preview retired: dimensions changed.");
                return;
            }
            if (!source_exact() || closed_->load(std::memory_order_acquire)) {
                frame.Close();
                stop(L"Preview retired: source changed.");
                return;
            }
            winrt::com_ptr<ID3D11Texture2D> texture, back;
            const auto access = frame.Surface().as<::Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess>();
            winrt::check_hresult(access->GetInterface(__uuidof(ID3D11Texture2D), texture.put_void()));
            D3D11_TEXTURE2D_DESC info{};
            texture->GetDesc(&info);
            if (info.Format != DXGI_FORMAT_B8G8R8A8_UNORM || info.SampleDesc.Count != 1
                || info.Width != static_cast<UINT>(captured_.width)
                || info.Height != static_cast<UINT>(captured_.height)) {
                frame.Close();
                stop(L"Preview retired: incompatible captured surface.");
                return;
            }
            winrt::check_hresult(swap_->GetBuffer(0, __uuidof(ID3D11Texture2D), back.put_void()));
            context_->CopyResource(back.get(), texture.get()); // GPU -> GPU only, no readback
            const HRESULT presented = swap_->Present(0, DXGI_PRESENT_DO_NOT_WAIT);
            frame.Close();
            if (presented == S_OK) {
                gate_.presented(GetTickCount64());
                if (presentations_++ == 0) {
                    status_ = L"Owned frame submitted; Stop clears preview.";
                }
            } else if (presented != DXGI_ERROR_WAS_STILL_DRAWING && presented != DXGI_STATUS_OCCLUDED) {
                winrt::check_hresult(presented);
                stop(L"Preview retired: unknown display status.");
            }
        } catch (...) {
            stop(L"Preview retired: graphics/OS failure.");
        }
    }

    LRESULT event(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
        const bool is_fixture = hwnd == fixture_;
        switch (msg) {
        case WM_COMMAND:
            // Only the actual owned button's click notification may start.
            if (is_fixture && HIWORD(wp) == BN_CLICKED && LOWORD(wp) == start_id
                && reinterpret_cast<HWND>(lp) == start_button_) { start(); return 0; }
            if (is_fixture && HIWORD(wp) == BN_CLICKED && LOWORD(wp) == stop_id
                && reinterpret_cast<HWND>(lp) == stop_button_) { stop(L"Stopped. Quit to retry."); return 0; }
            break;
        case WM_TIMER:
            if (is_fixture && wp == tick_id) { InvalidateRect(hwnd, nullptr, FALSE); poll(); return 0; }
            break;
        case WM_PAINT:
            if (is_fixture) { paint_fixture(hwnd); return 0; }
            // A hidden or retired preview never paints synthetic success.
            if (!gate_.active() || presentations_ == 0) {
                PAINTSTRUCT p{}; HDC dc = BeginPaint(hwnd, &p);
                RECT r{}; GetClientRect(hwnd, &r); FillRect(dc, &r, static_cast<HBRUSH>(GetStockObject(BLACK_BRUSH)));
                EndPaint(hwnd, &p); return 0;
            }
            break;
        case WM_ACTIVATEAPP:
            if (!wp && gate_.active()) stop(L"Preview retired: helper inactive.");
            break;
        case WM_WTSSESSION_CHANGE:
            if (wp == WTS_SESSION_LOCK || wp == WTS_SESSION_LOGOFF || wp == WTS_REMOTE_DISCONNECT || wp == WTS_CONSOLE_DISCONNECT)
                stop(L"Preview retired: session unavailable.");
            break;
        case WM_POWERBROADCAST:
            if (wp == PBT_APMSUSPEND) stop(L"Preview retired: system suspended.");
            break;
        case WM_DPICHANGED:
        case WM_DISPLAYCHANGE:
            if (gate_.active()) stop(L"Preview retired: display changed.");
            break;
        case WM_SIZE:
            if (gate_.active() && (wp == SIZE_MINIMIZED || (!is_fixture && !preview_exact(false))))
                stop(L"Preview retired: window minimized or resized.");
            break;
        case WM_CLOSE:
            if (is_fixture) {
                stop(L"Closed.");
                DestroyWindow(hwnd);
            } else if (hwnd == preview_) stop(L"Preview closed. Quit to retry.");
            return 0;
        case WM_DESTROY:
            if (is_fixture) {
                stop(L"Closed.");
                KillTimer(hwnd, tick_id);
                if (registered_) WTSUnRegisterSessionNotification(hwnd);
                registered_ = false;
                fixture_ = nullptr;
                start_button_ = stop_button_ = nullptr;
                PostQuitMessage(0);
            }
            return 0;
        default: break;
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    static LRESULT CALLBACK wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
        if (msg == WM_NCCREATE) {
            auto create = reinterpret_cast<CREATESTRUCTW*>(lp);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(create->lpCreateParams));
        }
        auto self = reinterpret_cast<Experiment*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        return self ? self->event(hwnd, msg, wp, lp) : DefWindowProcW(hwnd, msg, wp, lp);
    }

public:
    explicit Experiment(HINSTANCE instance) : instance_(instance) {}
    ~Experiment() {
        stop(L"Closed.");
        if (fixture_ && IsWindow(fixture_)) DestroyWindow(fixture_);
    }
    int run() {
        for (const wchar_t* name : {fixture_class, preview_class}) {
            WNDCLASSEXW wc{};
            wc.cbSize = static_cast<UINT>(sizeof(wc));
            wc.hInstance = instance_;
            wc.lpfnWndProc = &Experiment::wndproc;
            wc.lpszClassName = name;
            wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
            if (std::wcscmp(name, preview_class) == 0)
                wc.hbrBackground = static_cast<HBRUSH>(GetStockObject(BLACK_BRUSH));
            if (!RegisterClassExW(&wc)) return 2;
        }
        constexpr DWORD style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        const RECT r = window_rect(480, 300, style, GetDpiForSystem());
        fixture_ = CreateWindowExW(0, fixture_class, fixture_title, style,
            CW_USEDEFAULT, CW_USEDEFAULT, r.right-r.left, r.bottom-r.top,
            nullptr, nullptr, instance_, this);
        if (!fixture_) return 3;
        start_button_ = CreateWindowExW(0, L"BUTTON", L"Select this owned fixture",
            WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON, 18, 244, 230, 32, fixture_,
            reinterpret_cast<HMENU>(static_cast<INT_PTR>(start_id)), instance_, nullptr);
        stop_button_ = CreateWindowExW(0, L"BUTTON", L"Stop / clear",
            WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON, 262, 244, 150, 32, fixture_,
            reinterpret_cast<HMENU>(static_cast<INT_PTR>(stop_id)), instance_, nullptr);
        if (!start_button_ || !stop_button_) { DestroyWindow(fixture_); return 4; }
        EnableWindow(stop_button_, FALSE);
        registered_ = WTSRegisterSessionNotification(fixture_, NOTIFY_FOR_THIS_SESSION) != FALSE;
        if (!registered_ || !SetTimer(fixture_, tick_id, 66, nullptr)) {
            DestroyWindow(fixture_); return 5;
        }
        ShowWindow(fixture_, SW_SHOW);
        MSG m{};
        BOOL state;
        while ((state = GetMessageW(&m, nullptr, 0, 0)) > 0) {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        stop(L"Closed.");
        return state == -1 ? 6 : 0;
    }
};
} // namespace

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE, PWSTR command, int) {
    if (!command || std::wcscmp(command, L"--owned-window-experiment") != 0)
        return 64;
    // Process-local DPI only, no OS-wide settings. Unsupported/denied
    // process or graphics capability is a closed experimental path.
    if (!SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)) return 7;
    try {
        winrt::init_apartment(winrt::apartment_type::single_threaded);
        int result;
        {
            Experiment experiment(instance);
            result = experiment.run();
        }
        winrt::uninit_apartment();
        return result;
    } catch (...) { return 8; }
}
