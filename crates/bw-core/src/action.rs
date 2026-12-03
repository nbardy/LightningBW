use crate::obs::{loaded, page_count, visible_rows};
use crate::*;
use bw_sim::enums::unit_t;
use bw_sim::layout::N_UNIT_TYPES;
use bytemuck::{Pod, Zeroable};
use std::{fmt, mem::size_of};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Empty = 0,
    Move = 1,
    AttackMove,
    Attack,
    Build,
    Gather,
    Stop,
    Hold,
    Train,
    Load,
    Unload,
    Rally,
}

impl Verb {
    pub const fn mask(self) -> u32 {
        1 << self as u8
    }

    const ALL: [Self; 12] = [
        Self::Empty,
        Self::Move,
        Self::AttackMove,
        Self::Attack,
        Self::Build,
        Self::Gather,
        Self::Stop,
        Self::Hold,
        Self::Train,
        Self::Load,
        Self::Unload,
        Self::Rally,
    ];
}

pub(crate) fn verb_mask(row: &DynamicRow, pov: Pov) -> u32 {
    if row.owner() != pov as usize
        || loaded(row)
        || row.status & unit_t::status_flag_disabled != 0
        || row.status & unit_t::status_flag_completed == 0
    {
        return 0;
    }
    let mut mask = Verb::Stop.mask() | Verb::Hold.mask();
    if row.status & unit_t::status_flag_can_move != 0
        && row.status & unit_t::status_flag_burrowed == 0
    {
        mask |= Verb::Move.mask();
    }
    if row.type_owner & ATTACKER != 0 {
        mask |= Verb::Attack.mask();
        if mask & Verb::Move.mask() != 0 {
            mask |= Verb::AttackMove.mask();
        }
    }
    if row.type_owner & WORKER != 0 {
        mask |= Verb::Build.mask() | Verb::Gather.mask();
    }
    if row.type_owner & PRODUCER != 0 {
        mask |= Verb::Train.mask();
    }
    if row.type_owner & TRANSPORT != 0 {
        mask |= Verb::Load.mask() | Verb::Unload.mask();
    }
    if row.type_owner & (BUILDING | PRODUCER) == (BUILDING | PRODUCER) {
        mask |= Verb::Rally.mask();
    }
    mask
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
    None = 0,
    Pixel,
    Tile,
    Unit,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct ActionCommand {
    pub source_mask: [u32; 8],
    pub verb: u8,
    pub target_kind: u8,
    pub queued: u8,
    pub reserved: u8,
    pub page: u16,
    pub target_page: u16,
    pub x: i16,
    pub y: i16,
    pub target_token: u16,
    pub arg: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct ActionPacket {
    pub commands: [ActionCommand; 4],
}

const _: () = {
    assert!(size_of::<ActionCommand>() == 48);
    assert!(size_of::<ActionPacket>() == 192);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    None,
    Pixel(i16, i16),
    Tile(i16, i16),
    Unit(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedCmd {
    pub sources: Vec<u32>,
    pub verb: Verb,
    pub target: Target,
    pub arg: u16,
    pub queued: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionError {
    StaleSidecar,
    Terminal,
    Verb,
    Source,
    Target,
    Argument,
    Flags,
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid policy action: {self:?}")
    }
}

impl std::error::Error for ActionError {}

/// Decoder context binds the received page sidecars to the exact identities at a decision boundary.
pub struct ActionSidecar {
    epoch: u32,
    frame: u32,
    map_id: u32,
    pov: Pov,
    handles: Vec<u32>,
    first_page_only: bool,
}

impl ActionSidecar {
    pub fn from_pages(pages: &[DenseObs], slab: &WorldSlab, pov: Pov) -> Result<Self, ActionError> {
        let handles: Vec<_> = visible_rows(slab, pov).map(|r| r.handle).collect();
        let n = page_count(handles.len());
        if pages.len() != n {
            return Err(ActionError::StaleSidecar);
        }
        for (p, page) in pages.iter().enumerate() {
            if page.meta[..2] != [slab.header.epoch, slab.header.frame]
                || page.scalars[2] != p as f32
                || page.scalars[3] != n as f32
                || page.scalars[17] != pov as usize as f32
                || page.handle_sidecar.iter().enumerate().any(|(i, &local)| {
                    let rank = p * TOKENS + i;
                    local
                        != if rank < handles.len() {
                            rank as u32 + 1
                        } else {
                            0
                        }
                })
            {
                return Err(ActionError::StaleSidecar);
            }
        }
        Ok(Self {
            epoch: slab.header.epoch,
            frame: slab.header.frame,
            map_id: slab.header.map_id,
            pov,
            handles,
            first_page_only: false,
        })
    }

    /// Bind the fixed-shape policy ABI's first page to the same fog-filtered ranks as the encoder.
    pub fn from_compact_page(
        page: &CompactObs,
        slab: &WorldSlab,
        pov: Pov,
    ) -> Result<Self, ActionError> {
        let handles: Vec<_> = visible_rows(slab, pov)
            .take(TOKENS)
            .map(|r| r.handle)
            .collect();
        if page.meta[..2] != [slab.header.epoch, slab.header.frame]
            || page.scalars[2] != 0.0
            || page.scalars[17] != pov as usize as f32
            || page
                .handle_sidecar
                .iter()
                .enumerate()
                .any(|(i, &local)| local != if i < handles.len() { i as u32 + 1 } else { 0 })
        {
            return Err(ActionError::StaleSidecar);
        }
        Ok(Self {
            epoch: slab.header.epoch,
            frame: slab.header.frame,
            map_id: slab.header.map_id,
            pov,
            handles,
            first_page_only: true,
        })
    }

    fn row<'s>(&self, slab: &'s WorldSlab, page: u16, token: u16) -> Option<&'s DynamicRow> {
        if token as usize >= TOKENS {
            return None;
        }
        let rank = page as usize * TOKENS + token as usize;
        slab.row(*self.handles.get(rank)?)
    }
}

fn target_kind(verb: Verb) -> TargetKind {
    match verb {
        Verb::Move | Verb::AttackMove | Verb::Rally | Verb::Unload => TargetKind::Pixel,
        Verb::Build => TargetKind::Tile,
        Verb::Attack | Verb::Gather | Verb::Load => TargetKind::Unit,
        Verb::Stop | Verb::Hold | Verb::Train | Verb::Empty => TargetKind::None,
    }
}

fn decode_target(
    slab: &WorldSlab,
    sidecar: &ActionSidecar,
    c: &ActionCommand,
    verb: Verb,
    pov: Pov,
) -> Result<Target, ActionError> {
    let kind = target_kind(verb);
    if c.target_kind != kind as u8 {
        return Err(ActionError::Target);
    }
    let point = |scale| {
        (c.x >= 0
            && c.y >= 0
            && (c.x as u32) < slab.header.width * scale
            && (c.y as u32) < slab.header.height * scale)
            .then_some((c.x, c.y))
            .ok_or(ActionError::Target)
    };
    match kind {
        TargetKind::None => Ok(Target::None),
        TargetKind::Pixel => point(32).map(|(x, y)| Target::Pixel(x, y)),
        TargetKind::Tile => point(1).map(|(x, y)| Target::Tile(x, y)),
        TargetKind::Unit => {
            let target = sidecar
                .row(slab, c.target_page, c.target_token)
                .ok_or(ActionError::Target)?;
            let valid = match verb {
                Verb::Attack => {
                    target.owner() != pov as usize
                        && target.status & unit_t::status_flag_invincible == 0
                }
                Verb::Gather => target.type_owner & RESOURCE != 0,
                Verb::Load => target.owner() == pov as usize,
                _ => unreachable!(),
            };
            if !valid || loaded(target) {
                return Err(ActionError::Target);
            }
            Ok(Target::Unit(target.handle))
        }
    }
}

/// Resolves page-local tokens against one decision. Malformed packets are rejected atomically.
pub fn decode_action_cpu(
    packet: &ActionPacket,
    sidecar: &ActionSidecar,
    slab: &WorldSlab,
    pov: Pov,
) -> Result<Vec<DecodedCmd>, ActionError> {
    decode_commands_cpu(packet, sidecar, slab, pov)?
        .into_iter()
        .filter_map(Result::transpose)
        .collect()
}

/// Validate the decision once and decode commands independently for environments that drop
/// individual malformed commands.
pub fn decode_commands_cpu(
    packet: &ActionPacket,
    sidecar: &ActionSidecar,
    slab: &WorldSlab,
    pov: Pov,
) -> Result<[Result<Option<DecodedCmd>, ActionError>; 4], ActionError> {
    if slab.header.status & TERMINAL != 0 {
        return Err(ActionError::Terminal);
    }
    if (sidecar.epoch, sidecar.frame, sidecar.map_id, sidecar.pov)
        != (
            slab.header.epoch,
            slab.header.frame,
            slab.header.map_id,
            pov,
        )
        || !visible_rows(slab, pov)
            .take(if sidecar.first_page_only {
                TOKENS
            } else {
                usize::MAX
            })
            .map(|r| r.handle)
            .eq(sidecar.handles.iter().copied())
    {
        return Err(ActionError::StaleSidecar);
    }
    Ok(packet
        .commands
        .map(|c| decode_command(&c, sidecar, slab, pov)))
}

fn decode_command(
    c: &ActionCommand,
    sidecar: &ActionSidecar,
    slab: &WorldSlab,
    pov: Pov,
) -> Result<Option<DecodedCmd>, ActionError> {
    let verb = *Verb::ALL.get(c.verb as usize).ok_or(ActionError::Verb)?;
    if c.queued > 1 || c.reserved != 0 {
        return Err(ActionError::Flags);
    }
    if verb == Verb::Empty {
        if bytemuck::bytes_of(c).iter().any(|&b| b != 0) {
            return Err(ActionError::Verb);
        }
        return Ok(None);
    }
    if matches!(verb, Verb::Build | Verb::Train) && u32::from(c.arg) >= N_UNIT_TYPES {
        return Err(ActionError::Argument);
    }
    let target = decode_target(slab, sidecar, c, verb, pov)?;
    let mut sources = Vec::new();
    for (word, &bits) in c.source_mask.iter().enumerate() {
        let mut mask = bits;
        while mask != 0 {
            let token = word * 32 + mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let row = sidecar
                .row(slab, c.page, token as u16)
                .ok_or(ActionError::Source)?;
            if verb_mask(row, pov) & verb.mask() == 0 {
                return Err(ActionError::Source);
            }
            sources.push(row.handle);
        }
    }
    if sources.is_empty() {
        return Err(ActionError::Source);
    }
    Ok(Some(DecodedCmd {
        sources,
        verb,
        target,
        arg: c.arg,
        queued: c.queued != 0,
    }))
}
