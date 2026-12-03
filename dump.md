if I want to train an RL model on broodwar, locally on mac, how can i run lots of gams fast for many rolllouts? is there a fast rust bathc parllerel implimeitaon?

There is currently no off-the-shelf, batch-parallel Brood War simulator written in Rust. Existing Rust projects like bwapi-rs are client bindings to BWAPI for writing bots rather than native game engines. Because Brood War's deterministic simulation—fixed-point math, collision quirks, unit orders, and pathing—takes roughly 21,000 lines of tightly reverse-engineered logic, nobody has built a full-fidelity Rust or GPU-vectorized rewrite.   
GitHub

To get high rollout throughput locally on a Mac, the fastest route is embedding OpenBW directly in-process in C++ (or wrapping it in a thin Rust batch runner) rather than running the original Windows executable or going through BWAPI.   
GitHub

Engine Options on Apple Silicon
Engine	Language	macOS Native	RL Rollout Viability
OpenBW (OpenBW/openbw)	C++ (header-only core)	Yes	Best option. Faithful 1.16.1 engine built specifically for automated games and ML (used by OpenBW creator tscmoo, who trained the self-play RL bot Pluto).
openbw-go (marianogappa/openbw-go)	Pure Go	Yes	Benchmarks at ~10,500 FPS on one Apple M4 Pro core (~2 seconds per 15-minute / 21,600-frame game). Built primarily for replay streaming, though it exposes a low-level bwgame package and proves how fast OpenBW scales on Apple Silicon.
KopruluSector (n0madic/KopruluSector)	C99 / SDL3	Yes	New (late 2026) clean-room 1.17.0.1 / Remastered reimplementation. Aimed at playable clients rather than headless RL stepping.
Original 1.16.1 + BWAPI (Wine/Docker)	32-bit x86 Windows binary	No (emulated)	Avoid for local RL. Wine + x86 translation + per-process overhead + IPC stalls make high-FPS parallel rollouts painful.
How to Build a Fast Local Batch Runner on Mac
The real bottleneck in Brood War RL is rarely the game simulation itself—OpenBW already runs at tens of thousands of frames per second across Apple Silicon cores—it is BWAPI IPC, LAN socket syncing, and process-per-game overhead.   
GitHub

Skip BWAPI and embed bwgame.h directly in-process.Standard OpenBW bot setups launch two BWAPILauncher processes connected over local LAN. For RL, link directly against OpenBW's core headers (bwgame.h, actions.h). This lets you step both players in the same memory space with zero sockets, zero serialization, and zero process-spawn latency.   
GitHub
+ 1

Build a thin Rust (or C++) vectorized wrapper over OpenBW.Because OpenBW game instances are independent, you can wrap a minimal extern "C" shim around bwgame.h (env_create, env_reset, env_step, env_write_obs, env_push_action), compile it via cc/cxx in a Rust crate, and fan out 
N
N environments across CPU cores with rayon. Expose the batch step function to Python via PyO3 (or skip Rust and use nanobind + C++ thread pool directly).   
GitHub

Share static MPQ data immutably and clone state on reset.OpenBW ships without Blizzard assets and requires StarDat.mpq, BrooDat.mpq, and Patch_rt.mpq from a 1.16.1 install (1.18/Remastered MPQs are not supported by OpenBW). Load those static tables once into shared read-only memory across all worker threads, and snapshot a clean post-map-load state struct in RAM so reset() is a fast memcpy instead of re-parsing the .scx/.scm file.   
GitHub

Use frame-skipping to match policy latency.
Brood War runs at 24 logic frames per second, so running neural inference on every frame wastes compute. Stepping the policy once every 4 to 8 game frames—Pluto steps every 6 frames—lets OpenBW burn through intermediate ticks natively while cutting GPU inference calls by 6x.   
GitHub

Double-buffer rollouts for Apple Silicon unified memory.
Have your worker threads write flat observations (entity feature tensors + spatial minimap grids) straight into two pre-allocated contiguous buffers. While the GPU runs a batched forward pass on Buffer A, CPU threads step the OpenBW batch for Buffer B. Because CPU and GPU share unified memory on Mac, passing a contiguous buffer to MLX or PyTorch MPS avoids PCIe transfer overhead.

One architectural detail to plan for up front: OpenBW does not implement Blizzard's built-in computer AI in single-player mode. That works cleanly for pure self-play—your batched policy simply outputs actions for both Player 0 and Player 1 inside each environment—or you can compile a lightweight scripted opponent directly into the C++/Rust loop as an early curriculum baseline.   
GitHub

SO we dont need frames right we can just keep unit positosn to pass to our AI

Right—you skip pixel rendering completely. Headless OpenBW never rasterizes a screen; your wrapper reads structured state directly out of OpenBW's C++ memory structs.

You still step OpenBW's internal 24 FPS simulation ticks (pulling an observation every 4–8 ticks), so there are no RGB frames—and unlike Atari, you do not need frame-stacking to infer motion because velocity, facing, and cooldowns already live in memory.

Passing only unit (x, y) coordinates is too thin for Brood War, though. Without map geometry, visibility, and combat state, the policy cannot see cliffs, choke points, cooldowns, or economy. The standard setup (used by AlphaStar and OpenBW RL bots like Pluto) splits the observation into three compact tensors:

Entity tokens ([N_entities, F]): One feature vector per visible unit, resource node, and active spell object (Psi Storm, Dark Swarm, Scarabs, Nuke dots). Beyond (x, y), pull unit type, owner, HP/shields/energy, weapon cooldown, velocity (vx, vy), heading, current order + target, build/train progress, and status flags (cloaked, burrowed, detected, lifted, stimmed). Brood War caps total map units at 1,700, so padding to 256–512 visible entities per player covers nearly every real game state.

Low-res spatial grid ([C, 64, 64] or [C, 128, 128]): Encodes what point lists cannot—walkability, buildability, ground elevation/ramps (high-ground miss chance and vision), Zerg creep, and fog-of-war / currently visible masks. Static terrain channels only need to be computed once per map and cached; only visibility, creep, and coarse unit-density channels update per step.

Global scalars ([G]): Minerals, gas, supply used/available, race, completed/in-progress upgrades and tech, and elapsed game ticks.

Keeping units as structured entity tokens also pays off on the action side: a pointer-network head can select unit groups and issue targeted commands (attack(target_entity_id), right_click(x, y)) directly over the token list instead of predicting raw screen clicks. You will still want a recurrent state or attention memory across steps, but strictly to track partial observability—remembering scouted tech buildings and enemy armies after they vanish into the fog of war.

in the typical competitions does it need frames? or allowed to read game state?

And can openBW do many games in parllale? Does it run on wgpu? or cpu? huge gpu bathc pparle would be nice, maybe we sudy openBW and prot to wgpu bathc paralel?



And yea we want a map encoder and global state player state entiy state unit state, fog of war hidddn, yes

1. Competitions: Pixels vs. Game State
All standard Brood War AI competitions (SSCAIT, AIIDE, BASIL, SCHNAIL) run on BWAPI, which gives bots direct access to structured game state—no rendered frames or screen pixels are required.   
GIST Scholar

Fog of war is strictly enforced: Tournaments disable Flag::CompleteMapInformation (enabling it is treated as a maphack). You get full static terrain geometry (walkability, tile elevation, ramps) at game start, full state for your own units and economy, and state for enemy entities only while currently visible.   
www.starcraftai.com
+ 1

Real-time compute cap: Tournaments enforce a 55 ms per-frame limit (repeated violations forfeit the game), usually on CPU-only tournament servers. Keeping your policy architecture compact pays off directly at tournament time.   
nova.wolfwork.com

Asymmetric training trick: Because OpenBW gives you full state in memory, you can pass unmasked global state to the critic during training (asymmetric actor-critic) while strictly masking the actor to BWAPI-legal fog-of-war observations. That speeds up value learning massively with zero transfer gap to live competitions.

2. CPU Parallel OpenBW vs. Porting to wgpu
OpenBW is 100% CPU-based, and yes, it runs massively in parallel across CPU cores. Each game state instance is self-contained and independent, so spinning up 64–256 environments across a multi-threaded Rust (rayon) or C++ worker pool is straightforward.   
GitHub

Porting full OpenBW to wgpu compute shaders is almost certainly a trap, for four concrete hardware reasons:

Brutal SIMD / warp divergence: OpenBW is ~21,000 lines of branching state machines—unit order queues, iscript.bin attack-frame bytecodes, target acquisition loops, spell timers, and A* / regional pathfinding. Putting one game per GPU thread causes massive divergence across 32-wide SIMD groups (one lane pathing a Dragoon around a ramp stalls the other 31 lanes).

Pointer chasing & dynamic lists: Brood War relies heavily on intrusive linked lists (units, sprites, projectiles, tile occupancy lists) and per-map lookup grids. Those blow past fast threadgroup/shared memory and turn into uncoalesced global memory thrashing on GPU.

Sim-to-real fidelity cost: Brood War gameplay depends on quirky 1.16.1 fixed-point math (mineral-walk, worker stacking, Hold-Position Lurkers, Dragoon stutter-stepping). Porting that bug-for-bug into WGSL would take months, and any subtle divergence breaks transfer to real BWAPI matches.

CPU OpenBW won't be your bottleneck anyway: OpenBW runs at ~10,000+ FPS on a single modern CPU core; across 8–10 cores you are looking at 80k–100k+ game frames/sec (~15,000+ policy steps/sec at frame-skip 6). On Apple Silicon unified memory, CPU worker threads can write flat observation tensors directly into shared GPU buffers with zero PCIe transfer cost, keeping the GPU busy on policy forward/backward passes while CPU threads step the next batch in lockstep.

The one case where wgpu makes sense: Building a stripped-down, SoA micro-only sandbox (e.g., 12v12 Marines/Zerglings with simplified physics and collision) in WGSL for millions of steps/sec of combat pretraining, then transferring/fine-tuning on real CPU OpenBW for full-game macro + BWAPI fidelity.

3. Structuring Your Observation Encoders
Your split maps cleanly onto both OpenBW memory reads and BWAPI competition callbacks:

Static Map Encoder (run once per game, cache the output): Encode static terrain channels—walkability, buildability, ground elevation/ramps, and base/choke layout—once on reset(). Reuse the cached spatial feature map every step instead of re-encoding static terrain.   
GIST Scholar

Dynamic Spatial Grid (updated per step): Concatenate lightweight per-step spatial channels—explored mask, currently visible fog-of-war mask, Zerg creep, active AoE spells (Storm, Dark Swarm, Nuke), and coarse unit presence—with the cached static map features.

Global / Player State: Own minerals, gas, supply used/available, race, opponent race, completed + in-progress tech/upgrades bitmask, and game clock.

Entity / Unit Tokens (FoW-masked): One token per own unit, neutral mineral/geyser, and currently visible enemy unit, carrying (x, y), (vx, vy), heading, unit type, HP/shields/energy, weapon cooldown, current order, build progress, and status flags.

Handling Hidden State Behind Fog of War: Pair a recurrent state (or memory tokens) with deterministic "last-seen" ghost tokens maintained by your wrapper—specifically for buildings and recently vanished enemy units, tagged with a is_visible flag and a normalized frames_since_seen age scalar. That prevents your policy from wasting recurrent capacity just remembering where the opponent's Barracks or Natural Nexus was scouted two minutes ago.

and so i thnk we skip BW API and train a bot on our own rust thing then mak eit W AI compatbkle at infernce time but for train dial in the rust rollout

Yes—decoupling your training harness from BWAPI and sharing a canonical Rust observation/action layer is the cleanest way to get both high local rollout throughput and clean tournament transfer.

Recommended 3-Crate Rust Workspace
bw-core (shared contract): Defines your canonical ObsTensor, ActionCmd, feature normalizers, static map feature extraction, and deterministic "last-seen" fog-of-war ghost tracker. Neither training nor competition code touches raw engine types directly—everything converts into bw-core first.

bw-sim (training backend): Wraps OpenBW's C++ core headers (bwgame.h, actions.h) behind a thin extern "C" shim, steps 
N
N independent environments in parallel with rayon, and writes directly into flat contiguous buffers for MLX or PyTorch. Zero BWAPI overhead, zero LAN sockets, zero IPC.

bw-bot (competition backend): Loads your exported model weights (e.g., ONNX Runtime, Candle, or Burn on CPU) and translates BWAPI 4.4.0 callbacks into the exact same bw-core structs.

5 Sim-to-Real Traps to Lock Down Early
Skipping BWAPI during training works as long as your Rust OpenBW wrapper does not accidentally exploit things real BWAPI forbids or behaves differently on:

Inject realistic command latency during training.
In real LAN/tournament games, issued commands do not take effect on the next frame—there is a multi-frame turn delay before units respond (BWAPI 4.4.0 explicitly models turn-size-aware latency compensation). If you train with 0-frame delay in OpenBW, the policy will learn brittle micro that cancels its own attacks on real servers. Add a configurable 2–6 frame FIFO action delay queue inside bw-sim (or domain-randomize it across 2–6 frames).

Restrict bw-sim to legal player wire commands.
Route actions through OpenBW's player action queue (actions.h) rather than mutating game structs directly. Respect Brood War's 12-unit selection cap—if your policy selects a group of 30 units, have bw-core automatically chunk it into multiple 12-unit selections and commands so the exact same translation logic works identically under BWAPI.

Match BWAPI's exact field visibility and coordinate units.
Audit every feature pulled from OpenBW memory against what BWAPI 4.4.0 exposes with CompleteMapInformation disabled:

Use identical units everywhere (pixels vs. 8px walk tiles vs. 32px build tiles, plus consistent angle/velocity scaling).

Mask enemy fields that vanish in fog, and handle enemy unit disappearance the same way BWAPI does (units leaving vision stop updating until re-spotted). Keeping the ghost-unit tracker in bw-core guarantees both backends produce identical tensors.

Plan around StarCraft 1.16.1's 32-bit DLL constraint.Original StarCraft 1.16.1 with BWAPI 4.4.0 loads in-process AI modules as 32-bit Windows MSVC DLLs (i686-pc-windows-msvc), which crates like bwapi-rs can cross-compile cleanly via cargo-xwin. Running a neural net inside a 32-bit DLL is painful because of memory caps and 32-bit runtime support. Instead, either build a standalone BWAPI Client executable (e.g., via rsbwapi) or keep a tiny 32-bit BWAPI DLL that pipes bw-core structs over local shared memory to a 64-bit Rust inference binary—letting you run fast quantized 64-bit CPU inference well inside the 55 ms/frame tournament budget.   
GitHub

Run a tensor-parity test before serious training.
Because openbw/bwapi runs the real BWAPI 4.4.0 interface natively on top of OpenBW without Windows, you can run one short scripted match through both bw-sim and bw-bot (attached to openbw/bwapi) and diff the emitted ObsTensor buffers frame-by-frame. Fixing any coordinate, elevation, cooldown, or visibility mismatch up front eliminates silent sim-to-real bugs later.
