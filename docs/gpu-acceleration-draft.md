# Nanami Graphics Subsystem Architecture

## 1. Overview

Nanami Graphics Subsystem は，Nanami Native Application および Alter 上で動作する Application に対して，Hardware Accelerated Graphics，Software Rendering，Display Management を提供する．

GPU Driver Server の共通 Rendering Interface として Vulkan を採用し，Rendering と Display Management を独立した Interface として定義する．

GPU 固有の処理は各 Hardware Backend に，OS 固有の ABI は各 Alter Personality に集約する．

## 2. Design Principles

- GPU Driver Server の共通 Rendering Interface として Vulkan を採用する．
- Render Device と Display Device を独立して管理する．
- Capability-based Resource Management は Nanami の Userland Stack 内で完結させる．
- A9N Microkernel に GPU 固有の Kernel Object，Capability Type，System Call を追加しない．
- Nanami の既存 Device Model および Service Discovery Mechanism を利用する．
- 従来の Framebuffer Device との互換性を維持する．
- Hardware Vulkan Driver が存在しない環境では Mesa Lavapipe（LVP）を利用する．
- Nanami Native Application には Vulkan API を提供する．
- Alter/Linux および Alter/FreeBSD には各 OS の DRM/KMS ABI を提供する．
- Alter 上の Application に Nanami Native Interface を直接公開しない．
- Rendering Buffer は可能な限り Zero-copy で共有する．
- Control Path，Data Path，Event Path を分離する．
- GPU Command Submission および Presentation は非同期実行を基本とする．
- Hardware-specific な処理を共通 Interface に持ち込まない．

## 3. Architecture

```mermaid
flowchart TD
    subgraph Native["Nanami Native"]
        APP["Native Application"]
        HON["Honoka"]
        VK["Vulkan Client Library"]

        APP --> VK
        HON --> VK
    end

    subgraph Linux["Alter/Linux"]
        LA["Linux Application"]
        LM["Mesa"]
        LD["Linux DRM / KMS"]

        LA --> LM --> LD
    end

    subgraph BSD["Alter/FreeBSD"]
        BA["FreeBSD Application"]
        BM["Mesa"]
        BD["FreeBSD DRM / KMS"]

        BA --> BM --> BD
    end

    subgraph Graphics["Nanami Graphics Subsystem"]
        GPU["GPU Driver Server"]
        BUFFER["Graphics Buffer Management"]
        DISPLAY["Display Driver Server"]

        GPU --- BUFFER
        DISPLAY --- BUFFER
    end

    VK --> GPU
    LD --> GPU
    BD --> GPU

    LD --> DISPLAY
    BD --> DISPLAY
    HON --> DISPLAY

    GPU --> INTEL["Intel Vulkan Driver"]
    GPU --> LVP["Mesa Lavapipe"]
    GPU --> VIRT["VirtIO-GPU Venus"]
    GPU --> V3D["Mesa V3DV"]

    DISPLAY --> FB["Framebuffer Device"]
    DISPLAY --> IGD["Intel Display Engine"]
    DISPLAY --> VD["Virtual Display"]
```

Graphics Subsystem は以下の3つの論理的な Component から構成する．

| Component | Responsibility |
|---|---|
| GPU Driver Server | Vulkan Command Execution |
| Display Driver Server | Display Mode，Scanout，Presentation |
| Graphics Buffer Management | Buffer Allocation，Sharing，Synchronization，Resource Management |

各 Component は論理的な責務の分割を表す．

必ずしも個別の Process として実装する必要はなく，同一の Driver Server が複数の Interface を実装することを許容する．

## 4. Device Model

### 4.1. Render Device

Render Device は画像の生成および GPU Compute を担当する．

- Graphics Pipeline
- Compute Pipeline
- Shader Execution
- Texture Mapping
- Rasterization
- Buffer Operation
- Image Operation
- Command Submission
- GPU Synchronization

Rendering Interface には Vulkan を採用する．

```rust
pub enum RenderDeviceType {
    IntegratedGpu,
    DiscreteGpu,
    VirtualGpu,
    Cpu,
}
```

### 4.2. Display Device

Display Device は描画済みの Image を Display に出力する．

- Display Mode Enumeration
- Mode Setting
- Scanout
- Page Flip
- Vertical Blank
- Display Plane Management
- Hardware Cursor
- Presentation
- Hotplug

```rust
pub enum DisplayDeviceType {
    Framebuffer,
    Native,
    Virtual,
}
```

Display Device は Vulkan に依存しない．

### 4.3. Render Device と Display Device の関係

```mermaid
flowchart TD
    APP["Application"]
    RENDER["Render Device"]
    BUFFER["Graphics Buffer"]
    DISPLAY["Display Device"]
    MONITOR["Monitor"]

    APP -->|"Rendering Commands"| RENDER
    RENDER -->|"Write"| BUFFER
    BUFFER -->|"Scanout"| DISPLAY
    DISPLAY --> MONITOR
```

| Feature | Render Device | Display Device |
|---|:---:|:---:|
| Triangle Rendering | Yes | No |
| Shader Execution | Yes | No |
| Texture Mapping | Yes | No |
| Compute Shader | Yes | No |
| Image Generation | Yes | No |
| Mode Setting | No | Yes |
| Refresh Rate Management | No | Yes |
| Scanout | No | Yes |
| Page Flip | No | Yes |
| VBlank | No | Yes |
| HDMI / DisplayPort Output | No | Yes |

物理的に同一の GPU に Render Engine と Display Engine が存在する場合でも，論理的には独立した Device として扱う．

### 4.4. Device Composition

以下の Device の組み合わせを許容する．

| Render Device | Display Device | Environment |
|---|---|---|
| Lavapipe | UEFI GOP | Legacy Framebuffer |
| Lavapipe | VirtIO-GPU 2D | QEMU |
| Lavapipe | Software Framebuffer | Software Rendering |
| Intel ANV | UEFI GOP | Intel Driver Development |
| Intel ANV | Intel Display | Intel Hardware Acceleration |
| Intel HasVK | Intel Display | Broadwell |
| Venus | VirtIO-GPU | Virtual Machine |
| V3DV | VC4 Display | Raspberry Pi 4B |
| Discrete GPU | Integrated Display | Hybrid Graphics |
| Any | None | Headless Rendering / Compute |

Render Device と Display Device の組み合わせが直接的な Buffer Sharing に対応していない場合は，GPU Blit または CPU Copy にフォールバックする．

## 5. GPU Driver Server Interface

### 5.1. Rendering API

GPU Driver Server の Rendering Interface には Vulkan の Object Model と操作体系を採用する．

独自の Graphics API，Shader Language，Graphics Pipeline Definition は導入しない．

| Vulkan Object | Responsibility |
|---|---|
| `VkInstance` | Vulkan Runtime |
| `VkPhysicalDevice` | Physical Render Device |
| `VkDevice` | Logical Device |
| `VkQueue` | Command Submission |
| `VkDeviceMemory` | Memory Allocation |
| `VkBuffer` | Linear Data |
| `VkImage` | Image Resource |
| `VkImageView` | Image Interpretation |
| `VkSampler` | Texture Sampling |
| `VkShaderModule` | SPIR-V Shader |
| `VkPipeline` | Graphics / Compute Pipeline |
| `VkDescriptorSet` | Resource Binding |
| `VkCommandPool` | Command Buffer Allocation |
| `VkCommandBuffer` | Command Recording |
| `VkSemaphore` | Queue Synchronization |
| `VkFence` | Host Synchronization |

Application は通常の Vulkan API を利用する．

```c
vkCreateInstance();
vkEnumeratePhysicalDevices();
vkCreateDevice();

vkCreateBuffer();
vkAllocateMemory();
vkBindBufferMemory();

vkCreateShaderModule();
vkCreateGraphicsPipelines();

vkBeginCommandBuffer();
vkCmdDraw();
vkEndCommandBuffer();

vkQueueSubmit();
```

Vulkan の Version，Feature，Extension は各 Backend が対応する範囲で公開する．

### 5.2. Wire Protocol

Vulkan の Process 間通信には，Mesa Venus Protocol を第一候補として採用する．

Venus は Vulkan Command の Serialization を提供する Protocol である．

```mermaid
flowchart LR
    APP["Vulkan Application"]
    ENC["Venus Encoder"]
    SHM["Shared Memory"]
    DEC["Venus Decoder"]
    BACKEND["Vulkan Backend"]

    APP --> ENC --> SHM --> DEC --> BACKEND
```

Venus の既存 Protocol Definition と Code Generator を可能な限り流用する．

Nanami Native では，Transport を A9N IPC，Shared Memory，Notification に適合させる．

Alter では VirtGPU DRM ABI を通じて Venus Protocol を利用する．

Vulkan の C ABI に含まれる Pointer，Handle，Extension Chain などを Process 間で直接共有しない．

### 5.3. Device Interface

Vulkan が提供する Rendering API に加えて，Session Management および Process 間 Resource Sharing のための Control Interface を定義する．

以下の Rust Code は論理的な Interface を表す．

```rust
pub trait GpuDriver {
    fn get_device_info(
        &self,
    ) -> Result<GpuDeviceInfo>;

    fn get_protocol_info(
        &self,
    ) -> Result<ProtocolInfo>;

    fn open_session(
        &self,
        descriptor: SessionDescriptor,
    ) -> Result<GpuSession>;
}
```

```rust
pub struct GpuDeviceInfo {
    pub vendor_id: u32,
    pub device_id: u32,

    pub device_type: RenderDeviceType,

    pub api_version: u32,
    pub driver_version: u32,

    pub device_uuid: [u8; 16],

    pub features: GpuFeatures,
}
```

```rust
pub struct GpuFeatures {
    pub external_memory: bool,
    pub external_semaphore: bool,
    pub timeline_semaphore: bool,
    pub host_visible_memory: bool,
    pub image_modifiers: bool,
}
```

```rust
pub struct ProtocolInfo {
    pub protocol_id: u32,
    pub major_version: u32,
    pub minor_version: u32,

    pub features: u64,
}
```

詳細な Vulkan Feature および Extension の取得には Vulkan の標準 Query API を利用する．

### 5.4. Session Interface

GPU Driver Server への接続単位として Session を定義する．

Session は Client ごとの Resource Namespace，Access Rights，Communication Channel を管理する．

```rust
pub trait GpuSession {
    fn create_channel(
        &self,
        descriptor: ChannelDescriptor,
    ) -> Result<GpuChannel>;

    fn create_resource(
        &self,
        descriptor: ResourceDescriptor,
    ) -> Result<ResourceHandle>;

    fn import_resource(
        &self,
        capability: ResourceCapability,
    ) -> Result<ResourceHandle>;

    fn export_resource(
        &self,
        resource: ResourceHandle,
        rights: ResourceRights,
    ) -> Result<ResourceCapability>;

    fn map_resource(
        &self,
        resource: ResourceHandle,
        range: MemoryRange,
    ) -> Result<SharedMapping>;

    fn release_resource(
        &self,
        resource: ResourceHandle,
    ) -> Result<()>;

    fn close(self) -> Result<()>;
}
```

Session Interface が管理する Resource は，Process 間共有，Memory Mapping，Protocol Transport に必要な資源とする．

通常の Vulkan Object は Vulkan Protocol 内で管理する．

すべての `VkBuffer`，`VkImage`，`VkPipeline` の生成で Nanami 固有の Control IPC を発行する必要はない．

### 5.5. Communication Channel

```rust
pub struct ChannelDescriptor {
    pub command_ring_size: u64,
    pub reply_ring_size: u64,
    pub protocol_version: u32,
}
```

```rust
pub struct GpuChannel {
    pub command_ring: SharedMemory,
    pub reply_ring: SharedMemory,

    pub notification: Notification,
    pub completion: Notification,
}
```

Command Ring と Reply Ring は論理的な通信領域を表す．

実際の Memory Layout，Synchronization，Reply Management は採用する Venus Protocol の仕様に適合させる．

### 5.6. Communication Path

| Path | Mechanism | Operation |
|---|---|---|
| Control | Synchronous IPC | Device Query |
| Control | Synchronous IPC | Session Creation |
| Control | Synchronous IPC | Resource Sharing |
| Control | Synchronous IPC | Resource Mapping |
| Data | Shared Memory | Vulkan Command |
| Data | Shared Memory | Command Reply |
| Data | Shared Memory | Texture Data |
| Data | Shared Memory | Vertex Data |
| Data | Shared Memory | Index Data |
| Event | Notification | Submission |
| Event | Notification | Completion |
| Event | Notification | Device Lost |
| Event | Notification | VBlank |

Vulkan Command は Client 側で Batch 化し，共有領域を利用して Server に転送する．

`vkCmdDraw()` などの Command Recording ごとに同期 IPC を発行しない．

Notification は可能な限り複数の Command に対して集約する．

## 6. Graphics Buffer Management

### 6.1. Buffer

Graphics Buffer は Render Device，Display Device，Application 間で共有可能な Memory Resource を表す．

```rust
pub struct BufferDescriptor {
    pub size: u64,
    pub alignment: u64,

    pub usage: BufferUsage,
    pub memory: MemoryType,
}
```

```rust
pub enum MemoryType {
    Automatic,
    System,
    DeviceLocal,
    HostVisible,
}
```

```rust
bitflags! {
    pub struct BufferUsage: u64 {
        const CPU_READ    = 1 << 0;
        const CPU_WRITE   = 1 << 1;
        const GPU_READ    = 1 << 2;
        const GPU_WRITE   = 1 << 3;
        const SCANOUT     = 1 << 4;
        const SHAREABLE   = 1 << 5;
    }
}
```

Graphics Buffer は以下の Memory Resource を表現可能とする．

- System RAM
- DMA-capable Memory
- GPU Local Memory
- Host-visible Device Memory
- PCI BAR Memory
- VirtIO-GPU Host Resource

すべての Graphics Buffer が CPU Mapping 可能であることを要求しない．

### 6.2. Buffer Interface

```rust
pub trait GraphicsBuffer {
    fn query(
        &self,
    ) -> Result<BufferInfo>;

    fn map(
        &self,
        access: CpuAccess,
    ) -> Result<SharedMapping>;

    fn begin_cpu_access(
        &self,
        access: CpuAccess,
    ) -> Result<()>;

    fn end_cpu_access(
        &self,
        access: CpuAccess,
    ) -> Result<()>;

    fn export(
        &self,
        rights: ResourceRights,
    ) -> Result<BufferCapability>;
}
```

CPU Access の開始および終了時に，Backend が必要な Cache Maintenance と Synchronization を実施する．

### 6.3. Image

Image は Graphics Buffer に対する画像としての解釈を定義する．

Memory Resource と Image Layout を分離する．

```rust
pub struct ImageDescriptor {
    pub width: u32,
    pub height: u32,

    pub format: FourCC,
    pub modifier: u64,

    pub planes: Vec<ImagePlane>,
}
```

```rust
pub struct ImagePlane {
    pub buffer: BufferHandle,
    pub offset: u64,
    pub stride: u32,
}
```

Image Format には DRM FourCC および DRM Format Modifier を採用する．

初期実装の対応対象を以下とする．

- `DRM_FORMAT_XRGB8888`
- `DRM_FORMAT_ARGB8888`
- `DRM_FORMAT_XBGR8888`
- `DRM_FORMAT_MOD_LINEAR`

将来的に以下を追加する．

- Multi-planar Image
- YUV Format
- Hardware-specific Tiling
- Framebuffer Compression
- HDR Format

### 6.4. Buffer Sharing

Buffer Sharing では以下の順に利用可能な転送方式を選択する．

1. Direct Buffer Sharing
2. GPU Blit / GPU Copy
3. CPU Copy

Direct Buffer Sharing の成立条件は以下とする．

- Render Device と Display Device が共通の Memory Resource を利用可能である．
- Image Format が双方で利用可能である．
- Format Modifier が双方で利用可能である．
- 必要な Alignment および Stride を満たす．
- Producer と Consumer 間で Synchronization が可能である．
- Resource Rights が必要な操作を許可している．

### 6.5. Buffer Lifetime

Graphics Buffer は以下の参照がすべて解放されるまで保持する．

- Client Handle
- Exported Capability
- CPU Mapping
- GPU Mapping
- Pending GPU Submission
- Display Scanout
- Pending Presentation

Client の終了によって，実行中の GPU Job が参照する Buffer を即座に解放しない．

## 7. Capability-based Resource Management

### 7.1. Responsibility

GPU Resource の Capability-based Management は Nanami Userland Stack 内で実装する．

A9N Kernel に GPU 固有の Capability Type を追加しない．

| Layer | Managed Resource |
|---|---|
| A9N | Memory Frame，Address Space，IPC，Notification |
| Alpha | Physical Memory，Process，Device Resource |
| Graphics Subsystem | Graphics Resource，Session，Access Rights |
| Vulkan Implementation | Vulkan Object，Pipeline，Command Buffer |

### 7.2. Resource Table

各 Session は独立した Resource Table を保持する．

```rust
pub struct ResourceEntry {
    pub object: GraphicsObject,
    pub rights: ResourceRights,
    pub generation: u32,
}
```

```rust
pub enum GraphicsObject {
    Device,
    Session,
    Buffer,
    Image,
    SyncObject,
    Display,
    Surface,
}
```

### 7.3. Resource Rights

```rust
bitflags! {
    pub struct ResourceRights: u64 {
        const READ        = 1 << 0;
        const WRITE       = 1 << 1;
        const MAP         = 1 << 2;
        const SHARE       = 1 << 3;
        const SUBMIT      = 1 << 4;
        const PRESENT     = 1 << 5;
        const MODESET     = 1 << 6;
        const WAIT        = 1 << 7;
        const SIGNAL      = 1 << 8;
    }
}
```

| Resource | Rights |
|---|---|
| Device | READ |
| Session | SUBMIT |
| Buffer | READ，WRITE，MAP，SHARE |
| Image | READ，WRITE，SHARE，PRESENT |
| Sync Object | WAIT，SIGNAL，SHARE |
| Display | READ，MODESET，PRESENT |
| Surface | PRESENT，SHARE |

### 7.4. Resource Handle

Resource Handle は Session-local とする．

```rust
pub struct ResourceHandle {
    pub index: u32,
    pub generation: u32,
}
```

- Handle は発行元 Session 内でのみ有効とする．
- Handle の再利用時には Generation を更新する．
- Handle の整数値のみで異なる Session の Resource を参照できないようにする．
- Session 間の Resource Transfer は Server が仲介する．
- Transfer 先の Rights は Transfer 元の Rights の部分集合とする．
- Transfer Capability の偽造および不正な再利用を防止する．
- Resource の破棄時には関連する Mapping と実行中の処理を考慮する．

## 8. Synchronization

### 8.1. Timeline Synchronization

Vulkan Timeline Semaphore と対応可能な Synchronization Model を採用する．

```rust
pub struct SyncPoint {
    pub object: SyncHandle,
    pub value: u64,
}
```

```rust
pub trait GraphicsSync {
    fn query(
        &self,
    ) -> Result<u64>;

    fn wait(
        &self,
        value: u64,
        timeout_ns: u64,
    ) -> Result<()>;

    fn signal(
        &self,
        value: u64,
    ) -> Result<()>;

    fn export(
        &self,
        rights: ResourceRights,
    ) -> Result<SyncCapability>;
}
```

### 8.2. Interface Mapping

| Interface | Synchronization Primitive |
|---|---|
| Vulkan | Semaphore / Fence |
| Linux DRM | DRM Syncobj / Sync File |
| FreeBSD DRM | DRM Synchronization ABI |
| Nanami Native | SyncPoint |
| Display | Acquire Fence / Release Fence |

Binary Fence，Timeline Semaphore，Implicit Synchronization の変換は各 Adapter で行う．

### 8.3. Presentation Synchronization

以下の3種類の完了状態を区別する．

- Rendering Completion
    - GPU による Image の生成が完了した状態．
- Presentation Completion
    - Image の表示が開始された状態．
- Buffer Release
    - Consumer が Image の参照を終了し，Producer が再利用可能になった状態．

```mermaid
sequenceDiagram
    participant A as Application
    participant G as GPU Server
    participant H as Honoka
    participant D as Display Driver

    A->>G: Submit Rendering
    A->>H: Present Image + Acquire Fence
    H->>G: Submit Composition
    G-->>G: Rendering Complete
    G-->>G: Composition Complete
    H->>D: Commit Image
    D-->>H: Presentation Complete
    H-->>A: Release Image
```

Direct Scanout 時には，対象の Image が Scanout から外れるまで Release しない．

## 9. Display Driver Server Interface

### 9.1. Display Interface

Display Driver は Vulkan への依存を持たない．

```rust
pub trait DisplayDriver {
    fn get_info(
        &self,
    ) -> Result<DisplayInfo>;

    fn enumerate_modes(
        &self,
    ) -> Result<Vec<DisplayMode>>;

    fn get_supported_formats(
        &self,
    ) -> Result<Vec<FormatModifier>>;

    fn import_image(
        &self,
        image: ImageCapability,
    ) -> Result<DisplayImage>;

    fn test_commit(
        &self,
        transaction: &DisplayTransaction,
    ) -> Result<()>;

    fn commit(
        &self,
        transaction: DisplayTransaction,
    ) -> Result<PresentResult>;

    fn wait_vblank(
        &self,
    ) -> Result<VBlankEvent>;
}
```

### 9.2. Display Features

```rust
bitflags! {
    pub struct DisplayFeatures: u64 {
        const MODESET          = 1 << 0;
        const PAGE_FLIP        = 1 << 1;
        const ATOMIC_COMMIT    = 1 << 2;
        const VBLANK           = 1 << 3;
        const DIRECT_SCANOUT   = 1 << 4;
        const HARDWARE_CURSOR  = 1 << 5;
        const DAMAGE_TRACKING  = 1 << 6;
        const HOTPLUG          = 1 << 7;
    }
}
```

各 Display Device は対応する Feature のみを公開する．

### 9.3. Display Mode

```rust
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub refresh_millihz: u32,
}
```

### 9.4. Display Transaction

Display State の変更を Transaction として表現する．

```rust
pub struct DisplayTransaction {
    pub mode: Option<DisplayMode>,
    pub planes: Vec<PlaneState>,
    pub flags: CommitFlags,
}
```

```rust
pub struct PlaneState {
    pub image: DisplayImage,

    pub source: Rectangle,
    pub destination: Rectangle,

    pub acquire: Option<SyncPoint>,
    pub damage: Vec<Rectangle>,
}
```

```rust
pub struct PresentResult {
    pub sequence: u64,

    pub presented: SyncPoint,
    pub released: SyncPoint,
}
```

`test_commit()` は実際の Display State を変更せずに，指定された Transaction の実行可否を検証する．

`commit()` は Transaction を受理し，Presentation に関する Synchronization Object を返す．

Atomic Commit に対応しない Device では，対応可能な Transaction の範囲を制限する．

## 10. Legacy Framebuffer Support

### 10.1. Overview

従来の Framebuffer Device は Display Device Adapter を介して Graphics Subsystem に接続する．

既存の Framebuffer Driver を全面的に再実装する必要はない．

```mermaid
flowchart TD
    APP["Application"]
    VK["Vulkan"]
    LVP["Mesa Lavapipe"]
    IMG["System Memory Image"]
    HON["Honoka"]
    ADAPTER["Framebuffer Adapter"]
    FB["Existing Framebuffer Driver"]

    APP --> VK --> LVP --> IMG
    IMG --> HON --> ADAPTER --> FB
```

### 10.2. Framebuffer Adapter

| Operation | Implementation |
|---|---|
| `get_info` | 既存 Framebuffer 情報を返す |
| `enumerate_modes` | 現在の解像度を返す |
| `get_supported_formats` | 現在の Pixel Format を返す |
| `import_image` | CPU Accessible Image を参照する |
| `test_commit` | 対応可能な Image と Mode を検証する |
| `commit` | Framebuffer に Image をコピーする |
| `damage` | 変更領域のみコピーする |
| Mode Setting | Optional |
| Hardware Page Flip | Optional |
| Hardware VBlank | Optional |
| Direct Scanout | Optional |

Hardware VBlank を取得できない場合は，必要に応じて Timer による Presentation Scheduling を提供する．

Timer による疑似 VBlank と Hardware VBlank は区別する．

### 10.3. Software Rendering

Hardware Vulkan Driver が存在しない場合は Mesa Lavapipe（LVP）を Render Device として利用する．

```mermaid
flowchart LR
    V["Vulkan"]
    L["Lavapipe"]
    C["CPU"]
    B["Graphics Buffer"]
    F["Framebuffer"]

    V --> L --> C --> B --> F
```

LVP は CPU 上で Vulkan Command を実行する．

Software Rendering と Hardware Rendering で Application Interface および GPU Server Protocol を共通化する．

### 10.4. Hardware Rendering with Legacy Display

Hardware Rendering に対応した後も，既存の Framebuffer Device を利用可能とする．

```mermaid
flowchart LR
    V["Vulkan"]
    G["Intel GPU"]
    B["Graphics Buffer"]
    C["Copy"]
    F["GOP Framebuffer"]

    V --> G --> B --> C --> F
```

Intel Display Engine の Native Driver が完成する前に，Hardware Accelerated Rendering を利用可能とする．

GPU Initialization によって Firmware が設定した Display State が破壊されないことを確認する．

## 11. Nanami Native Application Interface

### 11.1. Vulkan Client

Nanami Native Application は Vulkan Client Library を通じて GPU Driver Server を利用する．

```mermaid
flowchart TD
    APP["Native Application"]
    VK["Vulkan Client Library"]
    ENC["Venus Encoder"]
    IPC["A9N IPC / Shared Memory"]
    GPU["GPU Driver Server"]
    BACKEND["Vulkan Backend"]

    APP --> VK --> ENC --> IPC --> GPU --> BACKEND
```

Application は GPU Hardware の種類および Driver Server の実装を意識する必要がない．

### 11.2. Window System Integration

Nanami 固有の Vulkan Window System Integration（WSI）を提供する．

独自 Extension 名の候補を以下とする．

```text
VK_NNM_nanami_surface
```

```c
VkSurfaceKHR surface;

vkCreateNanamiSurfaceNNM(
    instance,
    &create_info,
    NULL,
    &surface
);
```

Surface 作成後は Vulkan の標準 Swapchain API を利用する．

```c
vkCreateSwapchainKHR();
vkGetSwapchainImagesKHR();
vkAcquireNextImageKHR();
vkQueueSubmit();
vkQueuePresentKHR();
```

### 11.3. Presentation

```mermaid
sequenceDiagram
    participant A as Application
    participant W as Nanami WSI
    participant G as GPU Server
    participant H as Honoka
    participant D as Display Driver

    A->>W: AcquireNextImage
    W-->>A: Swapchain Image
    A->>G: QueueSubmit
    A->>W: QueuePresent
    W->>H: Image + Acquire Fence
    H->>G: Composite
    H->>D: Commit
    D-->>H: Presentation Event
    H-->>W: Release Fence
```

### 11.4. Higher-level Graphics API

Native Application 向けの上位 Graphics API として以下を利用可能とする．

| API | Implementation |
|---|---|
| Vulkan | Native Vulkan Client |
| WebGPU | wgpu / Dawn over Vulkan |
| OpenGL | Mesa Zink over Vulkan |
| OpenGL ES | Mesa Zink over Vulkan |

各 API の利用可否は，Vulkan Backend の Feature および Extension に依存する．

## 12. Honoka Integration

Honoka は Graphics Buffer を利用する Compositor として動作する．

### 12.1. Surface Interface

```rust
pub trait Surface {
    fn attach(
        &self,
        image: ImageCapability,
    ) -> Result<()>;

    fn commit(
        &self,
        acquire: Option<SyncPoint>,
        damage: &[Rectangle],
    ) -> Result<ReleaseFence>;
}
```

### 12.2. Composition

```mermaid
flowchart TD
    N["Native Application"]
    L["Alter/Linux"]
    B["Alter/FreeBSD"]

    N --> I1["Image A"]
    L --> I2["Image B"]
    B --> I3["Image C"]

    I1 --> H["Honoka"]
    I2 --> H
    I3 --> H

    H --> GPU["Vulkan Composition"]
    GPU --> OUT["Scanout Image"]
    OUT --> D["Display Device"]
```

Honoka は Application ごとの Image を取得し，Vulkan を利用して Composition を行う．

Software Rendering 環境では LVP を利用可能とする．

従来の CPU Composition についても，低負荷な Framebuffer 環境向けに維持することを許容する．

### 12.3. Direct Scanout

以下の条件を満たす場合は Composition を省略し，Application の Image を直接 Display Device に渡すことを許容する．

- Application が対象 Display 全体を占有している．
- 他の Surface との合成が不要である．
- Display Device が対象 Image の Format と Modifier に対応する．
- Synchronization が成立する．
- 必要な Access Rights を保持する．

## 13. Alter/Linux and Alter/FreeBSD Integration

### 13.1. Overview

Alter/Linux および Alter/FreeBSD は各 OS の DRM/KMS ABI を提供する．

Nanami Native GPU Interface を Application に直接公開しない．

物理 GPU の種類に依存しない Rendering Interface として，VirtGPU DRM UAPI と Mesa Venus を利用する．

```mermaid
flowchart TD
    GL["OpenGL Application"]
    VK["Vulkan Application"]

    GL --> ZINK["Mesa Zink"]
    ZINK --> VENUS["Mesa Venus"]
    VK --> VENUS

    VENUS --> DRM["Alter DRM VirtGPU"]
    DRM --> SERVER["Nanami GPU Driver Server"]

    SERVER --> ANV["Intel ANV"]
    SERVER --> HASVK["Intel HasVK"]
    SERVER --> LVP["Lavapipe"]
    SERVER --> V3DV["V3DV"]
```

Intel i915 DRM UAPI を公開した場合，Mesa Iris および Mesa ANV は Intel 固有の Hardware Command Stream を生成する．

共通 Vulkan Server を利用する構成では，VirtGPU DRM UAPI を通じて Vulkan Command を転送する．

### 13.2. Device Nodes

```text
/dev/dri/card0
/dev/dri/renderD128
```

| Device | Responsibility |
|---|---|
| `/dev/dri/card0` | KMS，Display Management，Rendering |
| `/dev/dri/renderD128` | Unprivileged Rendering |

必要に応じて複数 Device を公開可能とする．

### 13.3. Interface Mapping

| DRM / KMS | Nanami Graphics Interface |
|---|---|
| DRM Device | Graphics Device |
| DRM File | GPU Session |
| GEM Object | Graphics Buffer |
| GEM Handle | Session-local Resource Handle |
| PRIME FD | Buffer Capability |
| DMA-BUF | Shared Graphics Buffer |
| DRM Syncobj | Graphics Sync |
| Sync File | Synchronization Adapter |
| VirtGPU Context | Venus Context |
| VirtGPU Execbuffer | Command Submission |
| VirtGPU Resource Blob | Shared Resource |
| KMS Connector | Display Output |
| KMS CRTC | Display Pipeline |
| KMS Plane | Display Plane |
| KMS Framebuffer | Display Image |
| Atomic Commit | Display Transaction |
| Page Flip Event | Presentation Event |

### 13.4. Common DRM Interface

初期の実装対象を以下とする．

- `DRM_IOCTL_VERSION`
- `DRM_IOCTL_GET_CAP`
- `DRM_IOCTL_SET_CLIENT_CAP`
- `DRM_IOCTL_GEM_CLOSE`
- `DRM_IOCTL_PRIME_HANDLE_TO_FD`
- `DRM_IOCTL_PRIME_FD_TO_HANDLE`
- `DRM_IOCTL_SYNCOBJ_CREATE`
- `DRM_IOCTL_SYNCOBJ_DESTROY`
- `DRM_IOCTL_SYNCOBJ_WAIT`
- `DRM_IOCTL_SYNCOBJ_SIGNAL`
- `DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT`
- `DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL`
- `DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD`
- `DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE`

実際の必須 ioctl は対象 Mesa および libdrm の実装に合わせて確定する．

### 13.5. VirtGPU Interface

Venus の利用に必要な VirtGPU Feature を実装する．

```text
VIRTGPU_PARAM_3D_FEATURES
VIRTGPU_PARAM_CAPSET_QUERY_FIX
VIRTGPU_PARAM_RESOURCE_BLOB
VIRTGPU_PARAM_HOST_VISIBLE
VIRTGPU_PARAM_CONTEXT_INIT
```

初期の実装対象を以下とする．

- `DRM_IOCTL_VIRTGPU_GETPARAM`
- `DRM_IOCTL_VIRTGPU_GET_CAPS`
- `DRM_IOCTL_VIRTGPU_CONTEXT_INIT`
- `DRM_IOCTL_VIRTGPU_RESOURCE_CREATE`
- `DRM_IOCTL_VIRTGPU_RESOURCE_CREATE_BLOB`
- `DRM_IOCTL_VIRTGPU_RESOURCE_INFO`
- `DRM_IOCTL_VIRTGPU_MAP`
- `DRM_IOCTL_VIRTGPU_EXECBUFFER`
- `DRM_IOCTL_VIRTGPU_WAIT`
- `DRM_IOCTL_VIRTGPU_TRANSFER_TO_HOST`
- `DRM_IOCTL_VIRTGPU_TRANSFER_FROM_HOST`

Alter 内で VirtGPU DRM UAPI を実装し，Nanami GPU Driver Server に接続する．

物理的な VirtIO Device や仮想 PCI Device の実装は必須としない．

ただし，Mesa および libdrm が必要とする Device Discovery 情報は整合性を保って提供する．

### 13.6. KMS Interface

初期の実装対象を以下とする．

- Connector Enumeration
- Encoder Enumeration
- CRTC Enumeration
- Plane Enumeration
- Mode Enumeration
- Dumb Buffer Allocation
- Framebuffer Creation
- Framebuffer Destruction
- Page Flip
- VBlank Event
- Atomic Modesetting

既存の Software DRM/KMS 実装を段階的に Graphics Buffer および Display Interface に接続する．

### 13.7. Virtual Display

通常の Alter 環境では，Honoka 上の Virtual Display を KMS Device として公開する．

```mermaid
flowchart TD
    APP["Linux / FreeBSD Application"]
    X["Xorg / Wayland Compositor"]
    KMS["Alter KMS"]
    V["Virtual Display"]
    H["Honoka"]
    D["Physical Display"]

    APP --> X --> KMS --> V --> H --> D
```

物理 Display の Mode Setting 権限は原則として Honoka が保持する．

物理 Display の直接制御が必要な場合に限り，Display Resource の管理権限を明示的に移譲する．

### 13.8. ABI-specific Implementation

Linux と FreeBSD で DRM の内部 Resource Management を可能な限り共有する．

以下の処理は各 Personality で実装する．

- ioctl Number Translation
- Structure Layout Translation
- File Descriptor Management
- Memory Mapping
- Event Delivery
- Device Discovery
- Error Code Translation
- Polling Interface
- File Descriptor Transfer

FreeBSD 側では Mesa Venus，Zink，libdrm の利用可否および依存する OS Interface を別途検証する．

### 13.9. Xorg / Wayland Integration

Hardware Accelerated Desktop の実現に必要な以下の機能を実装する．

- DRI3
- Present
- PRIME
- DMA-BUF Sharing
- Unix Domain Socket
- `SCM_RIGHTS`
- Explicit Synchronization
- Implicit Synchronization Compatibility
- EGL
- GBM

## 14. Intel GPU Backend

### 14.1. Target Hardware

初期の Hardware Acceleration Target は Intel Gen8〜Gen9.5 とする．

| CPU Generation | Platform | GPU Generation | GPU Example | Vulkan Driver |
|---|---|---|---|---|
| 5th | Broadwell | Gen8 | HD 5500 / 6000 | HasVK |
| 6th | Skylake | Gen9 | HD 520 / 530 | ANV |
| 7th | Kaby Lake | Gen9.5 | HD 620 / 630 | ANV |
| 8th | Kaby Lake-R | Gen9.5 | UHD 620 | ANV |
| 8th | Coffee Lake | Gen9.5 | UHD 630 | ANV |

Device の識別には PCI Vendor ID，Device ID，Revision ID を利用する．

### 14.2. Architecture

```mermaid
flowchart TD
    SERVER["GPU Driver Server"]
    VENUS["Venus Renderer"]
    VK["Vulkan Dispatch"]

    SERVER --> VENUS --> VK

    VK --> LVP["Lavapipe"]
    VK --> ANV["ANV / HasVK"]

    ANV --> KMD["Nanami Intel GPU Driver"]

    KMD --> MEM["GGTT / PPGTT"]
    KMD --> EXEC["Execlists"]
    KMD --> IRQ["Interrupt"]
    KMD --> RESET["Reset"]
```

Mesa ANV / HasVK が利用する i915 相当の機能は，内部 Adapter または Mesa Backend の移植によって提供する．

Intel 固有の Interface は GPU Driver Server 内部に限定する．

### 14.3. Responsibility

| Feature | Implementation |
|---|---|
| SPIR-V Compiler | Mesa |
| Shader Optimization | Mesa NIR |
| Intel Machine Code Generation | Mesa Intel Compiler |
| Vulkan Implementation | Mesa ANV / HasVK |
| Hardware Command Encoding | Mesa |
| PCI Device Management | Nanami |
| MMIO | Nanami |
| Forcewake | Nanami |
| GPU Memory Management | Nanami |
| GPU Page Table | Nanami |
| GPU Context Management | Nanami |
| Command Submission | Nanami |
| Interrupt Handling | Nanami |
| GPU Scheduling | Nanami |
| GPU Reset | Nanami |
| Display Controller | Nanami |

### 14.4. GPU Memory Management

Intel GPU の GGTT および PPGTT を管理する．

| Feature | GGTT | PPGTT |
|---|---|---|
| Name | Global Graphics Translation Table | Per-Process Graphics Translation Table |
| Address Space | Global | Per-Context / Per-VM |
| Usage | Display，Internal Resource | Rendering，Compute |
| Management | Intel Driver | Intel Driver |

```mermaid
flowchart TD
    F["Alpha Memory Frames"]

    F --> CPU["CPU Page Table"]
    F --> G["GGTT"]
    F --> P1["PPGTT A"]
    F --> P2["PPGTT B"]

    CPU --> A["Application"]
    G --> D["Display Engine"]
    P1 --> C1["GPU Context A"]
    P2 --> C2["GPU Context B"]
```

同一の Memory Frame を CPU と GPU の Address Space に Mapping することで，Zero-copy Memory Sharing を可能とする．

GPU Mapping の Lifetime，Cache Coherency，IOMMU Mapping，Resource Revocation の整合性を維持する．

### 14.5. Command Submission

Gen8 以降の Logical Ring Context および Execlists を利用する．

初期実装の対象を以下とする．

- Render Command Streamer（RCS）
- Logical Ring Context
- Execlists Submission
- Batch Buffer
- Completion Fence
- GPU Interrupt
- Engine Reset
- Hang Detection

以下の Engine は後続の実装対象とする．

- Blitter Command Streamer（BCS）
- Video Command Streamer（VCS）
- Video Enhancement Command Streamer（VECS）

### 14.6. Internal Hardware Interface

Intel Driver 内部では以下の Object を利用する．

```rust
GpuAddressSpace
GpuBuffer
GpuContext
GpuEngine
GpuSubmission
GpuFence
```

```rust
pub trait GpuAddressSpace {
    fn map(
        &self,
        buffer: &GpuBuffer,
        address: u64,
        offset: u64,
        size: u64,
        flags: MapFlags,
    ) -> Result<()>;

    fn unmap(
        &self,
        address: u64,
        size: u64,
    ) -> Result<()>;
}
```

```rust
pub trait GpuContext {
    fn submit(
        &self,
        submission: &GpuSubmission,
    ) -> Result<GpuFence>;
}
```

```rust
pub struct GpuSubmission {
    pub engine: EngineClass,

    pub batch_address: u64,
    pub batch_length: u64,

    pub resources: Vec<BufferReference>,

    pub waits: Vec<SyncPoint>,
    pub signals: Vec<SyncPoint>,
}
```

これらの Hardware-specific Interface は Nanami Native Application および Alter に公開しない．

## 15. Resource and Fault Management

GPU Driver Server は複数 Client 間で GPU Resource を多重化する．

以下の処理を Userland 内で実施する．

- Per-session Resource Management
- Memory Accounting
- Resource Quota
- GPU Address Space Isolation
- Submission Scheduling
- Pending Job Tracking
- Client Termination Handling
- GPU Fault Handling
- Device Lost Notification
- Engine Reset
- Resource Reclamation

GPU Driver Server は Client から受け取った Resource Handle，Offset，Size，Command Length，Access Rights を検証する．

GPU Hardware が提供する Memory Isolation と Nanami の Resource Management を組み合わせる．

User-level Capability の検証だけで GPU の Memory Isolation が成立するとは仮定しない．

## 16. IPC ABI

### 16.1. General Rules

- IPC ABI には固定幅整数型を利用する．
- Rust 固有の `Vec<T>`，`enum`，Pointer，Reference の内部表現を直接転送しない．
- 可変長 Data は Shared Memory 上の Offset と Length で参照する．
- Protocol Version を明示する．
- Feature Negotiation を提供する．
- 未対応 Operation は明示的な Error として返す．
- Control Message と Vulkan Command Stream を分離する．

### 16.2. Shared Memory Region

```rust
#[repr(C)]
pub struct SharedRegion {
    pub resource: u64,
    pub offset: u64,
    pub length: u64,
}
```

### 16.3. Control Operations

以下の Operation を Nanami 固有の Control Interface とする．

| Category | Operation |
|---|---|
| Device | `GET_DEVICE_INFO` |
| Device | `GET_PROTOCOL_INFO` |
| Session | `OPEN_SESSION` |
| Session | `CLOSE_SESSION` |
| Channel | `CREATE_CHANNEL` |
| Channel | `DESTROY_CHANNEL` |
| Resource | `CREATE_RESOURCE` |
| Resource | `RELEASE_RESOURCE` |
| Resource | `IMPORT_RESOURCE` |
| Resource | `EXPORT_RESOURCE` |
| Resource | `MAP_RESOURCE` |
| Resource | `UNMAP_RESOURCE` |
| Sync | `CREATE_SYNC` |
| Sync | `DESTROY_SYNC` |
| Sync | `WAIT_SYNC` |
| Sync | `SIGNAL_SYNC` |
| Sync | `QUERY_SYNC` |
| Display | `GET_DISPLAY_INFO` |
| Display | `ENUMERATE_MODES` |
| Display | `GET_SUPPORTED_FORMATS` |
| Display | `IMPORT_IMAGE` |
| Display | `RELEASE_IMAGE` |
| Display | `TEST_COMMIT` |
| Display | `COMMIT` |
| Display | `WAIT_VBLANK` |

具体的な Operation Number，Message Layout，Capability Transfer Method は Nanami の既存 Device Protocol に合わせて定義する．

## 17. Implementation Structure

以下は論理的な Module 構成案とする．

```text
graphics/
├── protocol/
│   ├── device.rs
│   ├── session.rs
│   ├── resource.rs
│   ├── channel.rs
│   ├── buffer.rs
│   ├── image.rs
│   ├── sync.rs
│   └── display.rs
│
├── server/
│   ├── device.rs
│   ├── session.rs
│   ├── capability.rs
│   ├── resource.rs
│   ├── scheduler.rs
│   └── venus.rs
│
├── render/
│   ├── lavapipe/
│   ├── intel/
│   │   ├── device.rs
│   │   ├── pci.rs
│   │   ├── mmio.rs
│   │   ├── forcewake.rs
│   │   ├── interrupt.rs
│   │   ├── reset.rs
│   │   ├── platform/
│   │   │   ├── broadwell.rs
│   │   │   ├── skylake.rs
│   │   │   ├── kabylake.rs
│   │   │   └── coffeelake.rs
│   │   ├── memory/
│   │   │   ├── ggtt.rs
│   │   │   ├── ppgtt.rs
│   │   │   ├── pat.rs
│   │   │   └── cache.rs
│   │   └── execution/
│   │       ├── engine.rs
│   │       ├── context.rs
│   │       ├── ring.rs
│   │       ├── execlists.rs
│   │       ├── batch.rs
│   │       └── fence.rs
│   ├── virtio/
│   └── v3d/
│
├── display/
│   ├── framebuffer/
│   ├── intel/
│   ├── virtio/
│   └── virtual/
│
└── client/
    ├── vulkan/
    ├── venus/
    └── wsi/

alter/
├── common/
│   └── drm/
│       ├── device.rs
│       ├── file.rs
│       ├── gem.rs
│       ├── prime.rs
│       ├── syncobj.rs
│       ├── virtgpu.rs
│       └── kms/
│           ├── connector.rs
│           ├── crtc.rs
│           ├── plane.rs
│           ├── framebuffer.rs
│           └── atomic.rs
├── linux/
│   └── drm/
└── freebsd/
    └── drm/
```

既存の Nanami Repository に統合する際には，現在の Directory Structure，Device Model，IPC Framework，Resource Management の実装に合わせて調整する．

## 18. Implementation Roadmap

### Phase 0. Feasibility Verification

- [ ] 既存 Nanami Device Interface の調査
- [ ] 既存 Framebuffer Driver の調査
- [ ] Honoka の Buffer Management の調査
- [ ] Alter/Linux DRM/KMS の既存実装の調査
- [ ] Mesa Venus Protocol の依存関係の調査
- [ ] virglrenderer の移植可能性の検証
- [ ] Mesa Lavapipe および LLVM の移植可能性の検証
- [ ] ANV / HasVK の必要な External Memory Feature の調査
- [ ] FreeBSD における Mesa Venus の利用可能性の調査

### Phase 1. Display Abstraction

- [ ] Display Device Interface
- [ ] Display Feature Negotiation
- [ ] Display Mode
- [ ] Display Transaction
- [ ] Framebuffer Adapter
- [ ] Damage Tracking
- [ ] Honoka Integration
- [ ] 既存 Framebuffer 環境の互換性維持

### Phase 2. Graphics Resource Management

- [ ] GPU Session
- [ ] Resource Table
- [ ] Resource Rights
- [ ] Graphics Buffer
- [ ] Image Descriptor
- [ ] Buffer Sharing
- [ ] CPU Mapping
- [ ] Synchronization Object
- [ ] Resource Lifetime Management

### Phase 3. Software Vulkan

- [ ] GPU Driver Server
- [ ] Venus Renderer
- [ ] Mesa Lavapipe
- [ ] Shared Memory Command Transport
- [ ] Reply Handling
- [ ] Resource Blob
- [ ] Host-visible Memory
- [ ] Offscreen Triangle Rendering
- [ ] Framebuffer Presentation

### Phase 4. Alter/Linux Vulkan

- [ ] VirtGPU DRM Device
- [ ] DRM Device Discovery
- [ ] GEM
- [ ] mmap
- [ ] VirtGPU Context
- [ ] VirtGPU Execbuffer
- [ ] VirtGPU Resource Blob
- [ ] Syncobj
- [ ] Mesa Venus
- [ ] `vulkaninfo`
- [ ] Offscreen Vulkan Rendering

### Phase 5. OpenGL and Desktop Integration

- [ ] Mesa Zink
- [ ] EGL
- [ ] GBM
- [ ] PRIME
- [ ] DMA-BUF
- [ ] DRI3
- [ ] Present
- [ ] Virtual KMS
- [ ] Xorg
- [ ] Xfce

### Phase 6. Intel Gen9 Hardware Acceleration

- [ ] PCI Device Detection
- [ ] BAR / MMIO Mapping
- [ ] Forcewake
- [ ] GPU Topology Detection
- [ ] GGTT Initialization
- [ ] PPGTT
- [ ] Logical Ring Context
- [ ] Execlists
- [ ] Batch Buffer Submission
- [ ] GPU Memory Write Test
- [ ] Completion Fence
- [ ] Interrupt Handling
- [ ] Engine Reset
- [ ] Mesa ANV Integration
- [ ] Hardware Accelerated Triangle Rendering

### Phase 7. Nanami Native Vulkan

- [ ] Vulkan Client Library
- [ ] Venus Client Transport
- [ ] Vulkan WSI
- [ ] Surface Management
- [ ] Swapchain
- [ ] Honoka GPU Composition
- [ ] WebGPU Integration

### Phase 8. Additional Intel Platforms

- [ ] Broadwell
- [ ] Mesa HasVK
- [ ] Skylake
- [ ] Kaby Lake
- [ ] Coffee Lake
- [ ] Generation-specific Workarounds

### Phase 9. Alter/FreeBSD Integration

- [ ] FreeBSD DRM ABI
- [ ] FreeBSD Device Discovery
- [ ] FreeBSD Memory Mapping
- [ ] FreeBSD Event Handling
- [ ] Mesa Venus / Zink Compatibility
- [ ] Vulkan Rendering
- [ ] OpenGL Rendering

### Phase 10. Native Display Driver

- [ ] Intel Display Pipeline
- [ ] Connector Detection
- [ ] EDID
- [ ] Display Plane
- [ ] Mode Setting
- [ ] Hardware Page Flip
- [ ] Hardware VBlank
- [ ] Hardware Cursor
- [ ] Direct Scanout
- [ ] Atomic Display Transaction

## 19. Evaluation

### 19.1. Functional Evaluation

- Vulkan Device Enumeration
- Vulkan Offscreen Rendering
- Vulkan Compute Shader
- Vulkan Swapchain Presentation
- OpenGL Rendering
- Multi-process Rendering
- Buffer Sharing
- Synchronization
- Client Termination
- GPU Fault Recovery
- Legacy Framebuffer Compatibility
- Alter/Linux Compatibility
- Alter/FreeBSD Compatibility

### 19.2. Performance Evaluation

- GPU Session Creation Latency
- Buffer Allocation Latency
- Buffer Mapping Latency
- Command Submission Latency
- Vulkan Command Serialization Overhead
- IPC Round-trip Latency
- Synchronization Latency
- CPU-to-GPU Transfer Bandwidth
- GPU-to-CPU Transfer Bandwidth
- Buffer Sharing Overhead
- Composition Latency
- Presentation Latency
- Frame Throughput
- CPU Utilization
- Memory Consumption

### 19.3. Comparison Targets

- Native Linux + Mesa ANV / HasVK
- Native Linux + Mesa Lavapipe
- Native Linux + Zink
- Nanami + Lavapipe
- Nanami + Intel GPU Backend
- Alter/Linux + Venus + Lavapipe
- Alter/Linux + Venus + Intel GPU Backend
- Alter/FreeBSD + Venus + Intel GPU Backend

Hardware Rendering の評価では，実際に Hardware Backend が選択されていることを確認する．

Software Rendering への暗黙的な Fallback を Hardware Acceleration の評価結果に含めない．

## 20. Design Summary

| Component | Design |
|---|---|
| Graphics API | Vulkan |
| GPU Driver Server Protocol | Mesa Venus |
| IPC Transport | A9N IPC / Shared Memory / Notification |
| Resource Management | Nanami User-level Capability |
| Memory Management | Alpha + Graphics Buffer Management |
| Synchronization | Timeline-based Synchronization |
| Native Application | Vulkan + Nanami WSI |
| WebGPU | wgpu / Dawn over Vulkan |
| OpenGL | Mesa Zink over Vulkan |
| Alter/Linux | DRM/KMS + VirtGPU |
| Alter/FreeBSD | DRM/KMS + VirtGPU |
| Software Rendering | Mesa Lavapipe |
| Intel Hardware Rendering | Mesa ANV / HasVK |
| Intel Command Submission | Execlists |
| Legacy Display | Framebuffer Adapter |
| Native Display | Display Driver Interface |
| Compositor | Honoka |
| Kernel Modification | 原則不要 |

## 21. Open Issues

本設計は Architecture および API の提案であり，以下の項目については実装前の検証を必要とする．

- 現行 Nanami Device Model との具体的な統合方法
- Venus Protocol の Transport 移植
- virglrenderer の Nanami Native 環境への移植
- Mesa Lavapipe と LLVM Runtime の依存関係
- Vulkan External Memory の Nanami 上での表現
- Vulkan External Semaphore の Nanami 上での表現
- Host-visible Memory と CPU Mapping の整合性
- Intel ANV / HasVK の i915 依存部分
- HasVK を Venus Renderer Backend として利用するための Feature 対応
- FreeBSD における Mesa Venus の利用可能性
- Zink が要求する Vulkan Extension の充足
- Vulkan WSI と Honoka の Buffer Ownership
- GPU MMU，IOMMU，Resource Revocation の整合性
- GPU Server における複数 Client の Isolation
- GPU Hang 発生時の Resource Recovery
- Vulkan Serialization による Performance Overhead

特に，Mesa Venus が利用可能な Vulkan Backend には External Memory などの追加要件が存在する．

Vulkan API に対応していることのみをもって，すべての Backend が Venus Renderer として動作可能であるとは仮定しない．

## 22. References

### Vulkan

- [Vulkan Specification](https://registry.khronos.org/vulkan/)
- [Vulkan Documentation](https://docs.vulkan.org/)
- [Vulkan Loader](https://github.com/KhronosGroup/Vulkan-Loader)

### Mesa

- [Mesa](https://gitlab.freedesktop.org/mesa/mesa)
- [Mesa Venus](https://docs.mesa3d.org/drivers/venus.html)
- [Venus Protocol](https://gitlab.freedesktop.org/virgl/venus-protocol)
- [virglrenderer](https://gitlab.freedesktop.org/virgl/virglrenderer)
- [Mesa Zink](https://docs.mesa3d.org/drivers/zink.html)
- [Mesa Lavapipe](https://gitlab.freedesktop.org/mesa/mesa/-/tree/main/src/gallium/frontends/lavapipe)
- [Mesa ANV](https://gitlab.freedesktop.org/mesa/mesa/-/tree/main/src/intel/vulkan)
- [Mesa HasVK](https://gitlab.freedesktop.org/mesa/mesa/-/tree/main/src/intel/vulkan_hasvk)
- [Mesa V3D](https://docs.mesa3d.org/drivers/v3d.html)

### DRM / KMS

- [Linux DRM Documentation](https://docs.kernel.org/gpu/)
- [DRM Userland Interfaces](https://docs.kernel.org/gpu/drm-uapi.html)
- [DRM KMS](https://docs.kernel.org/gpu/drm-kms.html)
- [DMA-BUF](https://docs.kernel.org/driver-api/dma-buf.html)
- [VirtGPU DRM UAPI](https://github.com/torvalds/linux/blob/master/include/uapi/drm/virtgpu_drm.h)

### Intel GPU

- [Linux i915 Documentation](https://docs.kernel.org/gpu/i915.html)
- [Linux i915 Driver](https://github.com/torvalds/linux/tree/master/drivers/gpu/drm/i915)
- [i915 DRM UAPI](https://github.com/torvalds/linux/blob/master/include/uapi/drm/i915_drm.h)
- [Intel GPU Tools](https://gitlab.freedesktop.org/drm/igt-gpu-tools)

### Other Implementations

- [Fuchsia Magma](https://fuchsia.googlesource.com/fuchsia/+/refs/heads/main/src/graphics/lib/magma/)
- [QEMU VirtIO-GPU](https://www.qemu.org/docs/master/system/devices/virtio/virtio-gpu.html)
- [wgpu](https://github.com/gfx-rs/wgpu)
- [Dawn](https://dawn.googlesource.com/dawn/)
