use bytemuck::{cast_slice, Pod, Zeroable};
use std::mem::{offset_of, size_of};

pub const MAP_SIDE: usize = 128;
pub const PLANE_WORDS: usize = MAP_SIDE * MAP_SIDE / 32;
pub const RESOURCE_CAPACITY: usize = 160;
pub const QUEUE_CAPACITY: usize = 256;
pub const EVENT_CAPACITY: usize = 128;
pub const EXTENSION_WORDS: usize = 4096 / 4;
pub const SMALL_SLAB_BYTES: usize = 48_128;
pub const LARGE_SLAB_BYTES: usize = 60_416;
pub const MAX_GPU_ROWS: usize = 2048;

/// Offsets and lengths in the header are in words, relative to the slab start.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SlabHeader {
    pub frame: u32,
    /// Current exact RNG state. The original seed belongs to the checkpoint.
    pub seed: u32,
    pub epoch: u32,
    pub map_id: u32,
    pub entity_count: u32,
    pub resource_count: u32,
    pub queue_count: u32,
    pub event_count: u32,
    pub engine_mode: u32,
    pub status: u32,
    pub overflow_flags: u32,
    pub width: u32,
    pub height: u32,
    pub row_capacity: u32,
    pub entities_offset: u32,
    pub resources_offset: u32,
    pub bitplanes_offset: u32,
    pub queues_offset: u32,
    pub events_offset: u32,
    pub extensions_offset: u32,
    pub extension_words: u32,
    pub slab_words: u32,
    pub elapsed_frames: u32,
    pub timing: [i32; 4],
    pub reserved: [u32; 5],
    pub players: [PlayerRecord; 2],
}

pub const TERMINAL: u32 = 1;
pub const OVERFLOW_ENTITIES: u32 = 1;
pub const OVERFLOW_RESOURCES: u32 = 2;
pub const OVERFLOW_QUEUES: u32 = 4;
pub const OVERFLOW_EVENTS: u32 = 8;
pub const OVERFLOW_EXTENSIONS: u32 = 16;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PlayerRecord {
    pub minerals: i32,
    pub gas: i32,
    /// Half-supply units by Zerg, Terran, Protoss race index.
    pub supply_used: [i32; 3],
    pub supply_max: [i32; 3],
    pub tech: [u32; 2],
    pub tech_researching: [u32; 2],
    /// Four full upgrade levels per word.
    pub upgrade_levels: [u32; 16],
    pub upgrading: [u32; 2],
    pub upgraded: [u32; 2],
    pub source_player: u32,
    pub race: u32,
    pub victory: i32,
    pub reward_bits: u32,
    pub timing: [i32; 6],
    pub reserved: [u32; 6],
}

/// Logical entity row. The packed slab transposes these 24 words into per-game word planes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct DynamicRow {
    pub x: i32,
    pub y: i32,
    pub vx: i32,
    pub vy: i32,
    pub hp: i32,
    pub shield: i32,
    pub energy: i32,
    pub status: u32,
    pub handle: u32,
    pub type_owner: u32,
    pub order_phase_heading: u32,
    pub target_handle: u32,
    pub goal: u32,
    pub wake_frame: u32,
    pub ground_ready: u32,
    pub air_ready: u32,
    pub lock_expiry: u32,
    pub queue_idx: u32,
    pub carrier_handle: u32,
    pub effect_idx: u32,
    pub observer_keys: [u32; 2],
    pub speed: i32,
    pub ext_idx: u32,
}

impl DynamicRow {
    pub fn unit_type(self) -> u16 {
        self.type_owner as u16
    }

    pub fn owner(self) -> usize {
        ((self.type_owner >> 16) & 255) as usize
    }
}

/// Source generation and slot are embedded in the nonzero persistent handle.
pub const fn entity_handle(slot: u32, generation: u32) -> u32 {
    (slot + 1) | (generation << 11)
}

pub const OBSERVABLE: u32 = 1 << 31;
pub const DETECTED: u32 = 1 << 30;
pub const WORKER: u32 = 1 << 24;
pub const PRODUCER: u32 = 1 << 25;
pub const TRANSPORT: u32 = 1 << 26;
pub const ATTACKER: u32 = 1 << 27;
pub const RESOURCE: u32 = 1 << 28;
pub const SIEGED: u32 = 1 << 29;
pub const BUILDING: u32 = 1 << 30;

pub const RESOURCE_DEPLETED: u32 = 1 << 31;
pub const RESOURCE_GATHERING: u32 = 1 << 30;
pub const RESOURCE_ATTACHMENT: u32 = (1 << 30) - 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct ResourceRow {
    pub amount: i32,
    pub handle: u32,
    /// Two one-based QueueNode indices. Zero is absent.
    pub gather_queue: u32,
    pub attachment_state: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct QueueNode {
    /// Low 16 bits are a one-based next index. High bits hold the kind.
    pub next_kind: u32,
    pub owner: u32,
    pub target_arg: u32,
    pub time_point: u32,
}

pub const QUEUE_ORDER: u32 = 1;
pub const QUEUE_GATHER: u32 = 2;
pub const QUEUE_BUILD: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct TimedEvent {
    pub kind: u32,
    pub due_frame: u32,
    pub source: u32,
    pub target: u32,
    pub position: u32,
    pub goal: u32,
    pub weapon: u32,
    /// One-based sequence in the event array, including simultaneous events.
    pub sequence: u32,
}

pub const EVENT_PROJECTILE: u32 = 1;
pub const SCRIPT_DEADLINE: u32 = u32::MAX;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extension {
    Unit = 1,
    Status = 2,
    Path = 3,
    Projectile = 4,
    Image = 5,
    Order = 6,
}

#[repr(usize)]
#[derive(Clone, Copy)]
pub enum Plane {
    Visible = 0,
    Explored = 2,
    Detected = 4,
    Psi = 6,
    Creep = 8,
    Blocking = 9,
}

#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pov {
    First = 0,
    Second = 1,
}

impl Pov {
    pub const ALL: [Self; 2] = [Self::First, Self::Second];
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Bitplanes(pub [[u32; PLANE_WORDS]; 10]);

impl Bitplanes {
    pub fn get(&self, plane: Plane, pov: Pov, x: usize, y: usize) -> bool {
        let i = y * MAP_SIDE + x;
        self.0[plane as usize + pov as usize][i / 32] & (1 << (i % 32)) != 0
    }

    pub fn set(&mut self, plane: Plane, pov: Pov, x: usize, y: usize) {
        let i = y * MAP_SIDE + x;
        self.0[plane as usize + pov as usize][i / 32] |= 1 << (i % 32);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bucket {
    Rows128,
    Rows256,
    Overflow,
}

impl Bucket {
    pub fn capacity(self, count: usize) -> usize {
        match self {
            Self::Rows128 => 128,
            Self::Rows256 => 256,
            Self::Overflow => count,
        }
    }
}

/// CPU-owned state. Finish a mutation batch before publishing the slab to an encoder.
#[derive(Clone)]
pub struct WorldSlab {
    pub header: SlabHeader,
    pub entities: Vec<DynamicRow>,
    pub resources: Vec<ResourceRow>,
    pub bitplanes: Bitplanes,
    pub queues: Vec<QueueNode>,
    pub events: Vec<TimedEvent>,
    pub extensions: Vec<u32>,
}

impl WorldSlab {
    pub fn new(width: u32, height: u32) -> Self {
        assert!((1..=128).contains(&width) && (1..=128).contains(&height));
        let mut slab = Self {
            header: SlabHeader {
                width,
                height,
                ..SlabHeader::zeroed()
            },
            entities: Vec::new(),
            resources: Vec::new(),
            bitplanes: Bitplanes::zeroed(),
            queues: Vec::new(),
            events: Vec::new(),
            extensions: vec![0],
        };
        slab.finish();
        slab
    }

    pub fn bucket(&self) -> Bucket {
        match self.entities.len() {
            0..=128 => Bucket::Rows128,
            129..=256 => Bucket::Rows256,
            _ => Bucket::Overflow,
        }
    }

    pub fn finish(&mut self) {
        self.entities.sort_unstable_by_key(|row| row.handle);
        assert!(self.entities.first().is_none_or(|row| row.handle != 0));
        assert!(self
            .entities
            .windows(2)
            .all(|rows| rows[0].handle < rows[1].handle));
        self.header = self.layout(self.bucket());
    }

    fn layout(&self, bucket: Bucket) -> SlabHeader {
        let n = self.entities.len();
        let cap = bucket.capacity(n);
        assert!(n <= cap, "entities exceed the selected slab bucket");
        let entities = size_of::<SlabHeader>() / 4;
        let resources = entities + cap * size_of::<DynamicRow>() / 4;
        let bitplanes =
            resources + self.resources.len().max(RESOURCE_CAPACITY) * size_of::<ResourceRow>() / 4;
        let queues = bitplanes + size_of::<Bitplanes>() / 4;
        let events = queues + self.queues.len().max(QUEUE_CAPACITY) * size_of::<QueueNode>() / 4;
        let extensions =
            events + self.events.len().max(EVENT_CAPACITY) * size_of::<TimedEvent>() / 4;
        SlabHeader {
            entity_count: n as u32,
            resource_count: self.resources.len() as u32,
            queue_count: self.queues.len() as u32,
            event_count: self.events.len() as u32,
            overflow_flags: u32::from(n > 256) * OVERFLOW_ENTITIES
                | u32::from(self.resources.len() > RESOURCE_CAPACITY) * OVERFLOW_RESOURCES
                | u32::from(self.queues.len() > QUEUE_CAPACITY) * OVERFLOW_QUEUES
                | u32::from(self.events.len() > EVENT_CAPACITY) * OVERFLOW_EVENTS
                | u32::from(self.extensions.len() > EXTENSION_WORDS) * OVERFLOW_EXTENSIONS,
            row_capacity: cap as u32,
            entities_offset: entities as u32,
            resources_offset: resources as u32,
            bitplanes_offset: bitplanes as u32,
            queues_offset: queues as u32,
            events_offset: events as u32,
            extensions_offset: extensions as u32,
            extension_words: self.extensions.len() as u32,
            slab_words: (extensions + self.extensions.len().max(EXTENSION_WORDS)) as u32,
            ..self.header
        }
    }

    /// Canonical contiguous image. A caller can promote a small game to a shared larger bucket.
    pub fn write_words(&self, bucket: Bucket, words: &mut Vec<u32>) {
        let h = self.layout(bucket);
        let start = words.len();
        words.resize(start + h.slab_words as usize, 0);
        let words = &mut words[start..];
        words[..h.entities_offset as usize].copy_from_slice(cast_slice(std::slice::from_ref(&h)));
        let cap = h.row_capacity as usize;
        for (i, row) in self.entities.iter().enumerate() {
            for (field, &value) in cast_slice::<_, u32>(std::slice::from_ref(row))
                .iter()
                .enumerate()
            {
                words[h.entities_offset as usize + field * cap + i] = value;
            }
        }
        fn copy<T: Pod>(words: &mut [u32], offset: u32, data: &[T]) {
            let values = cast_slice(data);
            words[offset as usize..offset as usize + values.len()].copy_from_slice(values);
        }
        copy(words, h.resources_offset, &self.resources);
        copy(
            words,
            h.bitplanes_offset,
            std::slice::from_ref(&self.bitplanes),
        );
        copy(words, h.queues_offset, &self.queues);
        copy(words, h.events_offset, &self.events);
        copy(words, h.extensions_offset, &self.extensions);
    }

    pub fn row(&self, handle: u32) -> Option<&DynamicRow> {
        self.entities
            .binary_search_by_key(&handle, |r| r.handle)
            .ok()
            .map(|i| &self.entities[i])
    }

    pub fn push_extension(&mut self, kind: Extension, payload: &[u32]) -> u32 {
        let i = self.extensions.len() as u32;
        self.extensions
            .extend([0x10000 | kind as u32, payload.len() as u32]);
        self.extensions.extend_from_slice(payload);
        i
    }

    pub fn extension(&self, offset: u32, kind: Extension) -> Option<&[u32]> {
        let i = offset as usize;
        let header = self.extensions.get(i..i + 2)?;
        (header[0] == (0x10000 | kind as u32))
            .then(|| self.extensions.get(i + 2..i + 2 + header[1] as usize))
            .flatten()
    }
}

const _: () = {
    assert!(size_of::<PlayerRecord>() == 192);
    assert!(size_of::<SlabHeader>() == 512);
    assert!(size_of::<DynamicRow>() == 96);
    assert!(size_of::<ResourceRow>() == 16);
    assert!(size_of::<Bitplanes>() == 20_480);
    assert!(size_of::<QueueNode>() == 16);
    assert!(size_of::<TimedEvent>() == 32);
    assert!(offset_of!(SlabHeader, players) == 128);
    assert!(offset_of!(SlabHeader, row_capacity) == 52);
    assert!(offset_of!(SlabHeader, elapsed_frames) == 88);
    assert!(offset_of!(PlayerRecord, reward_bits) == 140);
    assert!(offset_of!(DynamicRow, observer_keys) == 80);
};
