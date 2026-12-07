// NVIDIA Maxine video interpolation on the same adapter as the Vulkan game.
#include <cuda.h>
#include <condition_variable>
#include <future>
#include <mutex>
#include <optional>

namespace {
std::wstring system_cuda() {
    wchar_t directory[MAX_PATH]{};
    const auto size = GetSystemDirectoryW(directory, MAX_PATH);
    if (size == 0 || size >= MAX_PATH) throw std::runtime_error("CUDA system directory");
    return std::wstring(directory, size) + L"/nvcuda.dll";
}

struct VfgModel {
    Module cuda;
    Module cudart;
    Module image;
    Module ngx;
    Module effects;
    Module plugin;

    using Effect = void*;
    using Image = void*;
    int (*create)(const char*, Effect*);
    void (*destroy)(Effect);
    int (*set_u32)(Effect, const char*, unsigned);
    int (*set_image)(Effect, const char*, Image);
    int (*set_stream)(Effect, const char*, CUstream);
    int (*load)(Effect);
    int (*run)(Effect, int);
    int (*create_image)(unsigned, unsigned, int, int, unsigned, unsigned, unsigned, Image*);
    void (*dealloc_image)(Image);
    void (*destroy_image)(Image);
    int (*init_image)(Image, unsigned, unsigned, int, void*, int, int, unsigned, unsigned);
    int (*from_dxgi)(DXGI_FORMAT, int*, int*, unsigned char*);

    struct Mapping {
        CUexternalMemory external = nullptr;
        CUdeviceptr pixels = 0;
        Image image = nullptr;
    };
    std::array<Mapping, 3> mappings{};
    CUdevice device = 0;
    CUcontext context = nullptr;
    bool current = false;
    CUstream stream = nullptr;
    Effect effect = nullptr;

    explicit VfgModel(const std::wstring& root)
        : cuda(system_cuda()),
          cudart(root + L"/cudart64_12.dll"),
          image(root + L"/NVCVImage.dll"),
          ngx(root + L"/nvngxruntime.dll"),
          effects(root + L"/NVVideoEffects.dll"),
          plugin(root + L"/nvVFXVideoFrameGeneration.dll"),
          create(effects.get<decltype(create)>("NvVFX_CreateEffect")),
          destroy(effects.get<decltype(destroy)>("NvVFX_DestroyEffect")),
          set_u32(effects.get<decltype(set_u32)>("NvVFX_SetU32")),
          set_image(effects.get<decltype(set_image)>("NvVFX_SetImage")),
          set_stream(effects.get<decltype(set_stream)>("NvVFX_SetCudaStream")),
          load(effects.get<decltype(load)>("NvVFX_Load")),
          run(effects.get<decltype(run)>("NvVFX_Run")),
          create_image(image.get<decltype(create_image)>("NvCVImage_Create")),
          dealloc_image(image.get<decltype(dealloc_image)>("NvCVImage_Dealloc")),
          destroy_image(image.get<decltype(destroy_image)>("NvCVImage_Destroy")),
          init_image(image.get<decltype(init_image)>("NvCVImage_Init")),
          from_dxgi(image.get<decltype(from_dxgi)>("NvCVImage_FromD3DFormat")) {}

    void initialize(const LUID& luid) {
        checked(cuda.get<decltype(&cuInit)>("cuInit")(0), "initialize CUDA");
        int count = 0;
        checked(cuda.get<decltype(&cuDeviceGetCount)>("cuDeviceGetCount")(&count), "CUDA adapters");
        const auto get_device = cuda.get<decltype(&cuDeviceGet)>("cuDeviceGet");
        const auto get_luid = cuda.get<decltype(&cuDeviceGetLuid)>("cuDeviceGetLuid");
        bool found = false;
        for (int index = 0; index < count; ++index) {
            LUID candidate{};
            unsigned node = 0;
            checked(get_device(&device, index), "CUDA adapter");
            if (get_luid(reinterpret_cast<char*>(&candidate), &node, device) == CUDA_SUCCESS
                && node && std::memcmp(&candidate, &luid, sizeof(luid)) == 0) {
                found = true;
                break;
            }
        }
        if (!found) throw std::runtime_error("No CUDA adapter matches the Vulkan adapter");
        int major = 0, minor = 0;
        const auto attribute = cuda.get<decltype(&cuDeviceGetAttribute)>("cuDeviceGetAttribute");
        checked(attribute(&major, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR, device), "CUDA compute major");
        checked(attribute(&minor, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR, device), "CUDA compute minor");
        if (!((major == 8 && minor == 9) || (major == 12 && minor == 0))) {
            throw std::runtime_error("VFG requires a Windows Ada or Blackwell GeForce adapter");
        }
        checked(cuda.get<decltype(&cuDevicePrimaryCtxRetain)>("cuDevicePrimaryCtxRetain")(
                    &context, device), "retain CUDA context");
        const auto push = cuda.get<decltype(&cuCtxPushCurrent)>("cuCtxPushCurrent_v2");
        checked(push(context), "activate CUDA context");
        current = true;
        checked(cuda.get<decltype(&cuStreamCreate)>("cuStreamCreate")(&stream, CU_STREAM_NON_BLOCKING),
                "create VFG stream");
    }

    void map(size_t index, ID3D12Device* device12, ID3D12Resource* buffer,
             const D3D12_SUBRESOURCE_FOOTPRINT& layout) {
        auto& target = mappings[index];
        const auto resource = buffer->GetDesc();
        GameHandle handle;
        hr(device12->CreateSharedHandle(buffer, nullptr, GENERIC_ALL, nullptr, &handle.value),
           "export VFG buffer");
        CUDA_EXTERNAL_MEMORY_HANDLE_DESC external{};
        external.type = CU_EXTERNAL_MEMORY_HANDLE_TYPE_D3D12_RESOURCE;
        external.handle.win32.handle = handle.value;
        external.size = device12->GetResourceAllocationInfo(0, 1, &resource).SizeInBytes;
        external.flags = CUDA_EXTERNAL_MEMORY_DEDICATED;
        checked(cuda.get<decltype(&cuImportExternalMemory)>("cuImportExternalMemory")(
                    &target.external, &external), "import VFG buffer into CUDA");
        CUDA_EXTERNAL_MEMORY_BUFFER_DESC mapped{};
        mapped.size = resource.Width;
        checked(cuda.get<decltype(&cuExternalMemoryGetMappedBuffer)>("cuExternalMemoryGetMappedBuffer")(
                    &target.pixels, target.external, &mapped), "map VFG buffer");
        int color = 0, component = 0;
        unsigned char packing = 0;
        checked(from_dxgi(layout.Format, &color, &component, &packing), "set VFG color format");
        // NvCV owns the descriptor. The pixels are borrowed from the CUDA mapping.
        checked(create_image(1, 1, color, component, packing, 0, 1, &target.image),
                "allocate VFG image descriptor");
        dealloc_image(target.image);
        checked(init_image(target.image, layout.Width, layout.Height, static_cast<int>(layout.RowPitch),
                           reinterpret_cast<void*>(target.pixels), color, component, packing, 1),
                "attach VFG image pixels");
    }

    void configure(const D3D12_SUBRESOURCE_FOOTPRINT& layout, unsigned mode, unsigned shotDetection) {
        Effect replacement = nullptr;
        try {
            checked(create("VideoFrameGeneration", &replacement), "create VFG effect");
            checked(set_stream(replacement, "CudaStream", stream), "set VFG stream");
            checked(set_u32(replacement, "InputWidth", layout.Width), "set VFG width");
            checked(set_u32(replacement, "InputHeight", layout.Height), "set VFG height");
            checked(set_u32(replacement, "Mode", mode), "set VFG quality");
            checked(set_u32(replacement, "AutomaticShotChangeDetectionEnabled", shotDetection),
                    "set VFG shot detection");
            checked(set_image(replacement, "SrcImage0", mappings[0].image), "bind initial previous frame");
            checked(set_image(replacement, "SrcImage1", mappings[1].image), "bind initial current frame");
            checked(load(replacement), "load VFG model");
            checked(set_image(replacement, "DstImage0", mappings[2].image), "bind VFG result");
            checked(set_u32(replacement, "FrameMultiplier", 2), "select VFG 2x");
        } catch (...) {
            if (replacement) destroy(replacement);
            throw;
        }
        if (effect) destroy(effect);
        effect = replacement;
    }

    void generate(size_t next) {
        checked(set_image(effect, "SrcImage0", mappings[1 - next].image), "bind previous frame");
        checked(set_image(effect, "SrcImage1", mappings[next].image), "bind current frame");
        checked(set_u32(effect, "FrameIndex", 1), "select midpoint frame");
        checked(run(effect, 0), "run VFG");
    }

    ~VfgModel() {
        if (current) {
            if (stream) cuda.get<decltype(&cuStreamSynchronize)>("cuStreamSynchronize")(stream);
            if (effect) destroy(effect);
            for (const auto& buffer : mappings) {
                if (buffer.image) destroy_image(buffer.image);
                if (buffer.pixels) cuda.get<decltype(&cuMemFree)>("cuMemFree_v2")(buffer.pixels);
                if (buffer.external) {
                    cuda.get<decltype(&cuDestroyExternalMemory)>("cuDestroyExternalMemory")(buffer.external);
                }
            }
            if (stream) cuda.get<decltype(&cuStreamDestroy)>("cuStreamDestroy_v2")(stream);
            CUcontext popped = nullptr;
            cuda.get<decltype(&cuCtxPopCurrent)>("cuCtxPopCurrent_v2")(&popped);
        }
        if (context) cuda.get<decltype(&cuDevicePrimaryCtxRelease)>("cuDevicePrimaryCtxRelease_v2")(device);
    }
};

enum class VfgBudgetReason : uint32_t { none, modelOverBudget, inputLate };

struct VfgBudget {
    VfgBudgetReason reason = VfgBudgetReason::none;
    uint32_t modelUs = 0;
    uint32_t budgetUs = 0;
};

struct VfgControl {
    uint64_t revision;
    uint32_t mode;
    uint32_t shotDetection;
};

struct VfgStatus {
    VfgControl settings;
    uint32_t settingsRejected = 0;
    VfgBudget budget{};
};

uint32_t vfg_microseconds(Clock::duration duration) {
    return static_cast<uint32_t>(std::chrono::duration_cast<std::chrono::microseconds>(duration).count());
}

struct VfgGameRuntime {
    struct Job {
        uint64_t ready;
        uint64_t released;
        bool enabled;
        Clock::time_point arrival;
        Clock::duration interval;
    };
    const Callback callback;
    ComPtr<IDXGIFactory6> factory;
    std::unique_ptr<Gpu> gpu;
    ComPtr<IDXGISwapChain4> swap;
    ComPtr<ID3D12Resource> color;
    ComPtr<ID3D12Fence> shared;
    std::array<ComPtr<ID3D12Resource>, 3> buffers;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};
    GameHandle colorHandle, fenceHandle, timer;
    std::mutex mutex;
    std::condition_variable changed;
    std::thread worker;
    std::optional<Job> pending;
    Clock::time_point lastArrival{};
    Clock::duration interval{};
    bool stopping = false;
    bool processing = false;
    bool failed = false;
    uint32_t completed = 0;
    int32_t completedResult = 0;
    VfgControl requested;
    VfgStatus completedStatus;
    VfgStatus reportedStatus;

    VfgGameRuntime(const std::wstring& root, HWND window, const uint8_t* luid,
                   unsigned width, unsigned height, unsigned modelMode, bool automaticShotDetection,
                   Callback log)
        : callback(log), requested{0, modelMode, automaticShotDetection ? 1u : 0u},
          completedStatus{requested}, reportedStatus{requested} {
        LUID adapterLuid{};
        std::memcpy(&adapterLuid, luid, sizeof(adapterLuid));
        hr(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "create VFG DXGI factory");
        ComPtr<IDXGIAdapter1> adapter;
        hr(factory->EnumAdapterByLuid(adapterLuid, IID_PPV_ARGS(&adapter)), "find Vulkan adapter for VFG");
        gpu = std::make_unique<Gpu>(nullptr, adapter.Get());
        DXGI_SWAP_CHAIN_DESC1 description{};
        description.Width = width;
        description.Height = height;
        description.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        description.SampleDesc.Count = 1;
        description.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        description.BufferCount = 3;
        description.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
        ComPtr<IDXGISwapChain1> created;
        hr(factory->CreateSwapChainForHwnd(gpu->queue.Get(), window, &description, nullptr, nullptr, &created),
           "create VFG display swapchain");
        hr(created.As(&swap), "query VFG display swapchain");
        hr(factory->MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER), "configure VFG display window");

        D3D12_HEAP_PROPERTIES heap{};
        heap.Type = D3D12_HEAP_TYPE_DEFAULT;
        D3D12_RESOURCE_DESC resource{};
        resource.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        resource.Width = width;
        resource.Height = height;
        resource.DepthOrArraySize = 1;
        resource.MipLevels = 1;
        resource.Format = description.Format;
        resource.SampleDesc.Count = 1;
        resource.Flags = D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS |
                         D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        hr(gpu->device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_SHARED, &resource,
                    D3D12_RESOURCE_STATE_COMMON, nullptr, IID_PPV_ARGS(&color)), "create VFG game image");
        hr(gpu->device->CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&shared)), "create VFG game fence");
        hr(gpu->device->CreateSharedHandle(color.Get(), nullptr, GENERIC_ALL, nullptr, &colorHandle.value),
           "export VFG game image");
        hr(gpu->device->CreateSharedHandle(shared.Get(), nullptr, GENERIC_ALL, nullptr, &fenceHandle.value),
           "export VFG game fence");
        gpu->device->GetCopyableFootprints(&resource, 0, 1, 0, &footprint, nullptr, nullptr, nullptr);
        resource.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        resource.Width = uint64_t(footprint.Footprint.RowPitch) * height;
        resource.Height = 1;
        resource.Format = DXGI_FORMAT_UNKNOWN;
        resource.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        resource.Flags = D3D12_RESOURCE_FLAG_NONE;
        for (auto& buffer : buffers) {
            hr(gpu->device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_SHARED, &resource,
                        D3D12_RESOURCE_STATE_COMMON, nullptr, IID_PPV_ARGS(&buffer)), "create VFG model buffer");
        }
        timer.value = CreateWaitableTimerExW(nullptr, nullptr, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                                             TIMER_MODIFY_STATE | SYNCHRONIZE);
        std::promise<void> initialized;
        auto result = initialized.get_future();
        worker = std::thread([this, root, adapterLuid, initial = requested,
                              initialized = std::move(initialized)]() mutable {
            try {
                VfgModel model(root);
                model.initialize(adapterLuid);
                for (size_t i = 0; i < buffers.size(); ++i) {
                    model.map(i, gpu->device.Get(), buffers[i].Get(), footprint.Footprint);
                }
                model.configure(footprint.Footprint, initial.mode, initial.shotDetection);
                report_options(initial);
                initialized.set_value();
                process(model, initial);
                gpu->wait();
            } catch (...) {
                const auto error = std::current_exception();
                try { initialized.set_exception(error); }
                catch (const std::future_error&) {}
                try { std::rethrow_exception(error); }
                catch (const std::exception& e) {
                    report("vfg_worker_failed", "\"message\":" + quote(e.what()));
                }
                catch (...) {}
                {
                    std::lock_guard<std::mutex> lock(mutex);
                    failed = true;
                }
                changed.notify_all();
            }
        });
        try { result.get(); }
        catch (...) {
            worker.join();
            throw;
        }
    }

    void report(const char* event, const std::string& fields) const {
        const auto line = std::string("{\"event\":") + quote(event) + "," + fields + "}";
        callback(line.c_str());
    }

    void report_options(VfgControl options) const {
        report("vfg_options_applied", "\"mode\":" + std::to_string(options.mode) +
               ",\"automatic_shot_detection\":" + (options.shotDetection ? "true" : "false"));
    }

    void submit(uint64_t ready, uint64_t released, bool enabled, uint32_t& count, int32_t& result) {
        const auto now = Clock::now();
        std::unique_lock<std::mutex> lock(mutex);
        if (!changed.wait_for(lock, std::chrono::seconds(30), [this] { return failed || !pending; })
            || failed) throw std::runtime_error("VFG display worker unavailable");
        const auto gap = now - lastArrival;
        if (lastArrival != Clock::time_point{} && gap >= std::chrono::milliseconds(8)
            && gap <= std::chrono::milliseconds(100)) {
            interval = interval == Clock::duration{} ? gap : (interval * 7 + gap) / 8;
        } else interval = Clock::duration{};
        lastArrival = now;
        pending = Job{ready, released, enabled, now, interval};
        count = std::exchange(completed, 0u);
        result = completedResult;
        if (count != 0) reportedStatus = completedStatus;
        changed.notify_all();
    }

    VfgStatus update(VfgControl command) {
        std::lock_guard<std::mutex> lock(mutex);
        if (command.revision > requested.revision) requested = command;
        return reportedStatus;
    }

    void wait() {
        std::unique_lock<std::mutex> lock(mutex);
        if (!changed.wait_for(lock, std::chrono::seconds(30), [this] {
                return failed || (!pending && !processing);
            }) || failed) throw std::runtime_error("VFG display worker retirement failed");
        gpu->wait();
    }

    void sleep_until(Clock::time_point deadline) const {
        if (!timer.value) {
            std::this_thread::sleep_until(deadline);
            return;
        }
        using Ticks = std::chrono::duration<int64_t, std::ratio<1, 10000000>>;
        const auto remaining = std::chrono::duration_cast<Ticks>(deadline - Clock::now()).count();
        if (remaining <= 0) return;
        LARGE_INTEGER due{};
        due.QuadPart = -remaining;
        if (SetWaitableTimer(timer.value, &due, 0, nullptr, nullptr, FALSE)) {
            WaitForSingleObject(timer.value, INFINITE);
        } else {
            std::this_thread::sleep_until(deadline);
        }
    }

    void upload(const Job& job, size_t index) {
        gpu->wait();
        gpu->begin();
        hr(gpu->queue->Wait(shared.Get(), job.ready), "wait for Vulkan VFG input");
        auto* list = gpu->commands.Get();
        auto* buffer = buffers[index].Get();
        barrier(list, color.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        barrier(list, buffer, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_TEXTURE_COPY_LOCATION src{}, dst{};
        src.pResource = color.Get();
        src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        dst.pResource = buffer;
        dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        dst.PlacedFootprint = footprint;
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        barrier(list, buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        barrier(list, color.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        gpu->submit();
        hr(gpu->queue->Signal(shared.Get(), job.released), "release Vulkan VFG input");
        // Retire the D3D12 copy before CUDA reads the shared buffer.
        gpu->wait();
    }

    void display(size_t index) {
        gpu->begin();
        ComPtr<ID3D12Resource> back;
        hr(swap->GetBuffer(swap->GetCurrentBackBufferIndex(), IID_PPV_ARGS(&back)), "get VFG back buffer");
        auto* list = gpu->commands.Get();
        auto* buffer = buffers[index].Get();
        barrier(list, buffer, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        barrier(list, back.Get(), D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_TEXTURE_COPY_LOCATION src{}, dst{};
        src.pResource = buffer;
        src.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        src.PlacedFootprint = footprint;
        dst.pResource = back.Get();
        dst.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        barrier(list, back.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT);
        barrier(list, buffer, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        gpu->submit();
        hr(swap->Present(1, 0), "present VFG display frame");
    }

    void process(VfgModel& model, VfgControl initial) {
        size_t index = 0;
        bool previous = false;
        bool modelFailed = false;
        bool generationReported = false;
        constexpr unsigned missesBeforeWarning = 3;
        unsigned consecutiveMisses = 0;
        Clock::duration cost{};
        Clock::time_point nextProbe{};
        VfgStatus status{initial};
        for (;;) {
            Job job{};
            VfgControl command{};
            {
                std::unique_lock<std::mutex> lock(mutex);
                changed.wait(lock, [this] { return pending || stopping; });
                if (!pending) return;
                job = *pending;
                command = requested;
                pending.reset();
                processing = true;
                changed.notify_all();
            }
            upload(job, index);
            const auto start = Clock::now();
            const auto half = job.interval / 2;
            const auto deadline = job.arrival + half;
            const bool updateSettings = command.revision > status.settings.revision;
            const bool reload = updateSettings && (modelFailed || command.mode != status.settings.mode ||
                                                  command.shotDetection != status.settings.shotDetection);
            VfgBudget budget;
            bool generated = false;
            if (!reload && job.enabled && previous && !modelFailed && half > Clock::duration{}) {
                if (start >= deadline) {
                    budget.reason = VfgBudgetReason::inputLate;
                } else {
                    const auto available = deadline - start;
                    if (cost > available && start < nextProbe) {
                        budget = {VfgBudgetReason::modelOverBudget, vfg_microseconds(cost), vfg_microseconds(available)};
                    } else {
                        try {
                            model.generate(index);
                            const auto ready = Clock::now();
                            const auto elapsed = ready - start;
                            cost = cost == Clock::duration{} ? elapsed : (cost * 7 + elapsed) / 8;
                            nextProbe = ready + std::chrono::seconds(1);
                            generated = ready <= deadline;
                            if (!generated) {
                                budget = {VfgBudgetReason::modelOverBudget, vfg_microseconds(elapsed),
                                          vfg_microseconds(available)};
                            }
                        } catch (const std::exception& error) {
                            modelFailed = true;
                            report("vfg_model_failed", "\"message\":" + quote(error.what()));
                        }
                    }
                }
            }
            if (budget.reason == VfgBudgetReason::none) consecutiveMisses = 0;
            else if (consecutiveMisses < missesBeforeWarning) ++consecutiveMisses;
            if (generated) {
                const auto midpoint = Clock::now();
                display(2);
                gpu->wait();
                sleep_until(midpoint + half);
                if (!generationReported) {
                    report("vfg_generated", "\"model_ms\":" +
                           std::to_string(std::chrono::duration<double, std::milli>(cost).count()));
                    generationReported = true;
                }
            }
            display(index);
            if (updateSettings) {
                status.settings.revision = command.revision;
                status.settingsRejected = 0;
                if (reload) {
                    try {
                        model.configure(footprint.Footprint, command.mode, command.shotDetection);
                        status.settings = command;
                        modelFailed = false;
                        report_options(command);
                    } catch (const std::exception& error) {
                        status.settingsRejected = 1;
                        report("vfg_options_rejected", "\"message\":" + quote(error.what()));
                    }
                    cost = {};
                    nextProbe = {};
                }
            }
            index = 1 - index;
            previous = job.enabled && !reload;
            status.budget = consecutiveMisses >= missesBeforeWarning ? budget : VfgBudget{};
            {
                std::lock_guard<std::mutex> lock(mutex);
                completed = generated ? 2u : 1u;
                completedResult = modelFailed ? 1 : 0;
                completedStatus = status;
                processing = false;
            }
            changed.notify_all();
        }
    }

    ~VfgGameRuntime() {
        {
            std::lock_guard<std::mutex> lock(mutex);
            stopping = true;
        }
        changed.notify_all();
        worker.join();
        gpu->wait();
    }
};

void vfg_error(Callback callback, const std::exception& error) {
    const auto line = "{\"event\":\"vfg_runtime_failure\",\"message\":" + quote(error.what()) + "}";
    callback(line.c_str());
}
}

extern "C" int vfg_game_create(const wchar_t* root, void* window, const uint8_t* luid,
                               unsigned width, unsigned height, unsigned modelMode,
                               uint32_t automaticShotDetection, Callback callback,
                               void** out, intptr_t* color, intptr_t* fence) {
    try {
        if (modelMode > 2 || automaticShotDetection > 1) throw std::runtime_error("invalid VFG options");
        auto runtime = std::make_unique<VfgGameRuntime>(root, static_cast<HWND>(window), luid, width, height,
                                                        modelMode, automaticShotDetection != 0, callback);
        *color = reinterpret_cast<intptr_t>(runtime->colorHandle.value);
        *fence = reinterpret_cast<intptr_t>(runtime->fenceHandle.value);
        *out = runtime.release();
        return 0;
    } catch (const std::exception& error) {
        vfg_error(callback, error);
        return 1;
    }
}

extern "C" int vfg_game_present(void* handle, uint64_t ready, uint64_t released,
                                uint32_t enabled, uint32_t* count, int32_t* result) {
    auto& runtime = *static_cast<VfgGameRuntime*>(handle);
    try {
        runtime.submit(ready, released, enabled != 0, *count, *result);
        return 0;
    } catch (const std::exception& error) {
        vfg_error(runtime.callback, error);
        return 1;
    }
}

extern "C" int vfg_game_wait(void* handle) {
    auto& runtime = *static_cast<VfgGameRuntime*>(handle);
    try {
        runtime.wait();
        return 0;
    } catch (const std::exception& error) {
        vfg_error(runtime.callback, error);
        return 1;
    }
}

extern "C" void vfg_game_update(void* handle, uint64_t revision, uint32_t mode, uint32_t shotDetection,
                               VfgStatus* status) {
    *status = static_cast<VfgGameRuntime*>(handle)->update({revision, mode, shotDetection});
}

extern "C" void vfg_game_destroy(void* handle) {
    delete static_cast<VfgGameRuntime*>(handle);
}
