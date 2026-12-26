use core::sync::atomic::{AtomicPtr, Ordering};

use limine::{
    BaseRevision, RequestsEndMarker, RequestsStartMarker,
    memmap::{
        MEMMAP_ACPI_NVS, MEMMAP_ACPI_RECLAIMABLE, MEMMAP_BOOTLOADER_RECLAIMABLE,
        MEMMAP_EXECUTABLE_AND_MODULES, MEMMAP_MAPPED_RESERVED, MEMMAP_USABLE,
    },
    mp::MpInfo,
    request::{
        BootloaderInfoRequest, ExecutableAddressRequest, ExecutableCmdlineRequest, HhdmRequest,
        MemmapRequest, ModulesRequest, MpRequest, RsdpRequest,
    },
};

#[used]
#[unsafe(link_section = ".limine_requests_start")]
static START: RequestsStartMarker = RequestsStartMarker::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static BASE_REVISION: BaseRevision = BaseRevision::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static LOADER: BootloaderInfoRequest = BootloaderInfoRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static COMMAND_LINE: ExecutableCmdlineRequest = ExecutableCmdlineRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static DIRECT_MAP: HhdmRequest = HhdmRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static MEMORY_MAP: MemmapRequest = MemmapRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static KERNEL_ADDRESS: ExecutableAddressRequest = ExecutableAddressRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static ACPI: RsdpRequest = RsdpRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static CPUS: MpRequest = MpRequest::new(0);

#[used]
#[unsafe(link_section = ".limine_requests")]
static MODULES: ModulesRequest = ModulesRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests_end")]
static END: RequestsEndMarker = RequestsEndMarker::new();

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    Usable,
    Loader,
    Firmware,
    Reserved,
}

pub struct Region {
    pub start: u64,
    pub end: u64,
    pub kind: RegionKind,
}

pub struct BootInfo {
    pub loader_name: &'static str,
    pub loader_version: &'static str,
    pub command_line: &'static str,
    pub direct_map: u64,
    pub kernel_physical: u64,
    pub acpi: Option<u64>,
}

impl BootInfo {
    pub fn read() -> Self {
        assert!(
            BASE_REVISION.is_supported(),
            "this Limine version is too old for the kernel"
        );
        let loader = LOADER.response().expect("no bootloader information");

        Self {
            loader_name: loader.name(),
            loader_version: loader.version(),
            command_line: COMMAND_LINE.response().map_or("", |r| r.cmdline()),
            direct_map: DIRECT_MAP.response().expect("no direct map").offset,
            kernel_physical: KERNEL_ADDRESS
                .response()
                .expect("no kernel address")
                .physical_base,
            acpi: ACPI.response().map(|r| r.address as u64),
        }
    }

    pub fn regions(&self) -> impl Iterator<Item = Region> {
        let memory_map = MEMORY_MAP.response().expect("no memory map");
        memory_map.entries().iter().map(|entry| Region {
            start: entry.base,
            end: entry.base + entry.length,
            kind: match entry.type_ {
                MEMMAP_USABLE => RegionKind::Usable,
                MEMMAP_BOOTLOADER_RECLAIMABLE | MEMMAP_EXECUTABLE_AND_MODULES => RegionKind::Loader,
                MEMMAP_ACPI_RECLAIMABLE | MEMMAP_ACPI_NVS | MEMMAP_MAPPED_RESERVED => {
                    RegionKind::Firmware
                }
                _ => RegionKind::Reserved,
            },
        })
    }

    pub fn ram(&self) -> u64 {
        self.regions()
            .filter(|region| matches!(region.kind, RegionKind::Usable | RegionKind::Loader))
            .map(|region| region.end - region.start)
            .sum()
    }
}

static CPU_ENTRY: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());

pub fn modules() -> impl Iterator<Item = (&'static str, &'static [u8])> {
    let modules = MODULES.response().map_or(&[][..], |r| r.modules());
    modules.iter().map(|module| {
        let name = module.path().rsplit('/').next().unwrap_or("");
        (name, module.data())
    })
}

pub fn boot_apic_id() -> u32 {
    CPUS.response().map_or(0, |cpus| cpus.bsp_lapic_id)
}

pub fn other_apic_ids() -> impl Iterator<Item = u32> {
    let cpus = CPUS.response().map_or(&[][..], |cpus| cpus.cpus());
    cpus.iter()
        .map(|cpu| cpu.lapic_id)
        .filter(|&id| id != boot_apic_id())
}

pub fn start_cpu(apic_id: u32, id: usize, entry: fn(usize) -> !) {
    CPU_ENTRY.store(entry as *mut (), Ordering::Relaxed);
    let cpus = CPUS.response().map_or(&[][..], |cpus| cpus.cpus());
    if let Some(cpu) = cpus.iter().find(|cpu| cpu.lapic_id == apic_id) {
        cpu.bootstrap(enter_cpu, id as u64);
    }
}

unsafe extern "C" fn enter_cpu(info: &MpInfo) -> ! {
    let entry = CPU_ENTRY.load(Ordering::Relaxed);
    let entry: fn(usize) -> ! = unsafe { core::mem::transmute(entry) };
    entry(info.extra_argument() as usize)
}
