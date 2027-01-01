// Stand-in for Direct3D 12: a device that accepts every shader and draws nothing. The SR tool
// only needs it to see which shaders AMD's library would create. See windows.h.
#pragma once

#include <dxgi1_6.h>

typedef int D3D12_RESOURCE_STATES, D3D12_HEAP_FLAGS;
typedef unsigned D3D12_RESOURCE_FLAGS;
#define D3D12_HEAP_FLAG_NONE 0
#define D3D12_RESOURCE_FLAG_NONE 0u
#define D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS 4u
#define D3D12_RESOURCE_STATE_UNORDERED_ACCESS 0x8
#define D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE 0x40

enum D3D_FEATURE_LEVEL { D3D_FEATURE_LEVEL_12_0 };
enum D3D_ROOT_SIGNATURE_VERSION { D3D_ROOT_SIGNATURE_VERSION_1 };
enum D3D_SHADER_MODEL : int { D3D_SHADER_MODEL_6_6 = 0x66 };
enum D3D12_FEATURE {
    D3D12_FEATURE_SHADER_MODEL = 7,
    D3D12_FEATURE_D3D12_OPTIONS1 = 8,
    D3D12_FEATURE_D3D12_OPTIONS4 = 21,
};
enum D3D12_HEAP_TYPE { D3D12_HEAP_TYPE_DEFAULT = 1 };
enum D3D12_RESOURCE_DIMENSION { D3D12_RESOURCE_DIMENSION_TEXTURE2D = 3 };
enum D3D12_COMMAND_LIST_TYPE { D3D12_COMMAND_LIST_TYPE_DIRECT };
enum D3D12_PIPELINE_STATE_SUBOBJECT_TYPE {
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE = 0,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS = 6,
};

struct D3D12_FEATURE_DATA_SHADER_MODEL {
    D3D_SHADER_MODEL HighestShaderModel;
};
struct D3D12_FEATURE_DATA_D3D12_OPTIONS1 {
    BOOL WaveOps;
    UINT WaveLaneCountMin;
    UINT WaveLaneCountMax;
};
struct D3D12_FEATURE_DATA_D3D12_OPTIONS4 {
    BOOL Native16BitShaderOpsSupported;
};
struct D3D12_HEAP_PROPERTIES {
    D3D12_HEAP_TYPE Type;
};
struct D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DIMENSION Dimension;
    uint64_t Width;
    UINT Height;
    uint16_t DepthOrArraySize, MipLevels;
    DXGI_FORMAT Format;
    struct {
        UINT Count, Quality;
    } SampleDesc;
    D3D12_RESOURCE_FLAGS Flags;
};
struct D3D12_SHADER_BYTECODE {
    const void *pShaderBytecode;
    SIZE_T BytecodeLength;
};
struct D3D12_ROOT_SIGNATURE_DESC {
    UINT NumParameters;
};
struct D3D12_PIPELINE_STATE_STREAM_DESC {
    SIZE_T SizeInBytes;
    void *pPipelineStateSubobjectStream;
};

struct ID3D12Resource {
    D3D12_RESOURCE_DESC desc;
    D3D12_RESOURCE_DESC GetDesc() { return desc; }
    void Release() { delete this; }
};
struct ID3DBlob {
    void *GetBufferPointer() { return nullptr; }
    SIZE_T GetBufferSize() { return 0; }
    void Release() {}
};
/// Objects without state: root signatures, pipelines, command lists and their allocators.
struct StandInObject {
    HRESULT Close() { return S_OK; }
    void Release() {}
};
typedef StandInObject ID3D12RootSignature, ID3D12CommandAllocator, ID3D12GraphicsCommandList;

inline HRESULT standInObject(void **out) {
    static StandInObject instance;
    *out = &instance;
    return S_OK;
}

struct D3D12_COMPUTE_PIPELINE_STATE_DESC {
    ID3D12RootSignature *pRootSignature;
    D3D12_SHADER_BYTECODE CS;
};

/// Starts with a pointer to its function table, like a COM object, because the SR tool replaces
/// entries 11, 13 and 47 with its own functions.
struct ID3D12Device {
    void **table;

    HRESULT CheckFeatureSupport(D3D12_FEATURE feature, void *data, UINT size) {
        if (!data) return E_INVALIDARG;
        if (feature == D3D12_FEATURE_SHADER_MODEL && size >= sizeof(D3D12_FEATURE_DATA_SHADER_MODEL)) {
            static_cast<D3D12_FEATURE_DATA_SHADER_MODEL *>(data)->HighestShaderModel = D3D_SHADER_MODEL_6_6;
            return S_OK;
        }
        if (feature == D3D12_FEATURE_D3D12_OPTIONS1 && size >= sizeof(D3D12_FEATURE_DATA_D3D12_OPTIONS1)) {
            auto *o1 = static_cast<D3D12_FEATURE_DATA_D3D12_OPTIONS1 *>(data);
            o1->WaveOps = TRUE;
            o1->WaveLaneCountMin = 32;
            o1->WaveLaneCountMax = 64;
            return S_OK;
        }
        if (feature == D3D12_FEATURE_D3D12_OPTIONS4 && size >= sizeof(D3D12_FEATURE_DATA_D3D12_OPTIONS4)) {
            static_cast<D3D12_FEATURE_DATA_D3D12_OPTIONS4 *>(data)->Native16BitShaderOpsSupported = TRUE;
            return S_OK;
        }
        return E_FAIL;
    }
    HRESULT CreateCommittedResource(const D3D12_HEAP_PROPERTIES *, D3D12_HEAP_FLAGS, const D3D12_RESOURCE_DESC *desc,
                                    D3D12_RESOURCE_STATES, const void *, REFIID, void **out) {
        *out = new ID3D12Resource{*desc};
        return S_OK;
    }
    HRESULT CreateRootSignature(UINT, const void *, SIZE_T, REFIID, void **out) { return standInObject(out); }
    HRESULT CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE, REFIID, void **out) { return standInObject(out); }
    HRESULT CreateCommandList(UINT, D3D12_COMMAND_LIST_TYPE, ID3D12CommandAllocator *, void *, REFIID, void **out) {
        return standInObject(out);
    }
    void Release() {}
};
struct ID3D12Device2 : ID3D12Device {};

typedef HRESULT (*StandInCreateShader)(ID3D12Device *, const D3D12_COMPUTE_PIPELINE_STATE_DESC *, REFIID, void **);
inline HRESULT standInCreateShader(ID3D12Device *, const D3D12_COMPUTE_PIPELINE_STATE_DESC *, REFIID, void **out) {
    return standInObject(out);
}
inline HRESULT standInCheckFeatureSupport(ID3D12Device *dev, D3D12_FEATURE feature, void *data, UINT size) {
    return dev ? dev->CheckFeatureSupport(feature, data, size) : E_INVALIDARG;
}

inline HRESULT D3D12CreateDevice(IDXGIAdapter1 *, D3D_FEATURE_LEVEL, REFIID, void **out) {
    static void *table[64] = {};
    static ID3D12Device device{table};
    table[11] = reinterpret_cast<void *>(standInCreateShader);
    table[13] = reinterpret_cast<void *>(standInCheckFeatureSupport);
    *out = &device;
    return S_OK;
}
inline HRESULT D3D12SerializeRootSignature(const D3D12_ROOT_SIGNATURE_DESC *, D3D_ROOT_SIGNATURE_VERSION, ID3DBlob **blob,
                                           ID3DBlob **) {
    static ID3DBlob empty;
    *blob = &empty;
    return S_OK;
}
