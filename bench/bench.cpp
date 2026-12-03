// OpenBW batch-rollout baseline.  See docs/baseline_openbw.md.
//
// THREAD-SAFETY AUDIT of OpenBW (third_party/openbw/bwgame.h):
//  * global_state (dat tables, iscript, grp, tileset vf4/cv5) is only ever reached through
//    `const global_state&` (state_functions::global_st) and `const global_state*` (state::global).
//    Nothing in the sim writes to it after global_init(), and there are no function-local statics or
//    thread_locals in the headers, so ONE global_state is shared read-only by every thread.
//  * game_state (map tiles, regions, per-map unit/weapon/upgrade type tables) is NOT shareable across
//    threads: regions_t::region has `mutable pathfinder_flag/pathfinder_node` that the pathfinder writes
//    during play (game_types.h, marked "fixme: remove" upstream).  So every thread owns its own
//    game_state (+ state).  copy_state() copies `state` but SHARES the game_state pointer, which is
//    exactly right for per-thread snapshot/restore (same thread, same game_state).
//  * state_functions is not thread-safe per instance (mutable unit_finder_search_index) - one per game.
#include "bwgame.h"
#include "actions.h"

#include <chrono>
#include <thread>
#include <atomic>
#include <mutex>
#include <vector>
#include <string>
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <malloc/malloc.h>

using namespace bwgame;
using Clock = std::chrono::steady_clock;
static double secs(Clock::time_point a, Clock::time_point b) { return std::chrono::duration<double>(b - a).count(); }

// ------------------------------------------------------------------ config
struct Cfg {
	std::string data = "data/bw", map = "";
	std::string mode = "single";           // single | scale | replay-cmds | snap | mem
	std::string parity = "data/parity";    // replay-cmds: directory of <races>_<seed>.{cmds,bin}
	std::string races = "tz";              // one letter per player slot: t z p(not scripted)
	int frames = 14400;             // 10 game minutes
	int K = 8;                             // policy period in frames
	int games = 3;                         // single: games; scale: games per thread
	int threads = 1;
	uint32_t seed = 1;
	bool log_checkpoints = true;
	std::string scenario = "wraith_muta";   // micro: wraith_muta | mvz
	std::string trace;                       // default data/golden/micro_<scenario>.bin
	int reps = 100;                        // snap mode repetitions
	std::string out;                       // dump-regions: output file; record: path prefix
	int dump_a = -1, dump_b = -1;          // record: text-dump frame range
};

// ------------------------------------------------------------------ hashing
struct Fnv {
	uint64_t h = 1469598103934665603ull;
	void add(uint64_t v) { for (int i = 0; i < 8; ++i) { h ^= (v >> (8 * i)) & 0xff; h *= 1099511628211ull; } }
};

// ------------------------------------------------------------------ scripted policy
struct Brain { int last_build = -100000, last_overlord = -100000, last_hatch = -100000; bool attacking = false; };

struct Bot : action_functions {
	using action_functions::action_functions;
	Brain brain[2];
	uint64_t actions_ok = 0, actions_try = 0;
	// per-kind success counters: 0 mine,1 train,2 build,3 morph,4 attack
	uint64_t kok[5] = {}, ktry[5] = {};

	// ---- command recorder (parity harness): every action the policy issues is logged, then forwarded unchanged.
	// Line format (text, one action per line): `<frame> <player> <op> args`; unit refs are OpenBW unit_t::index, -1 = none.
	FILE* cmdlog = nullptr;
	void log_head(int p, char op) { fprintf(cmdlog, "%d %d %c", st.current_frame, p, op); }
	template<typename units_T> bool action_select(int p, units_T&& us) {
		if (cmdlog) { log_head(p, 'S'); int n = 0; for (unit_t* u : us) { (void)u; ++n; } fprintf(cmdlog, " %d", n); for (unit_t* u : us) fprintf(cmdlog, " %d", u ? (int)u->index : -1); fprintf(cmdlog, "\n"); }
		return action_functions::action_select(p, std::forward<units_T>(us));
	}
	bool action_select(int p, unit_t* u) {
		if (cmdlog) { log_head(p, 'S'); fprintf(cmdlog, " 1 %d\n", u ? (int)u->index : -1); }
		return action_functions::action_select(p, u);
	}
	bool action_train(int p, const unit_type_t* t) {
		if (cmdlog) { log_head(p, 'T'); fprintf(cmdlog, " %d\n", (int)t->id); }
		return action_functions::action_train(p, t);
	}
	bool action_build(int p, const order_type_t* o, const unit_type_t* t, xy_t<size_t> tp) {
		if (cmdlog) { log_head(p, 'B'); fprintf(cmdlog, " %d %d %d %d\n", (int)o->id, (int)t->id, (int)tp.x, (int)tp.y); }
		return action_functions::action_build(p, o, t, tp);
	}
	bool action_default_order(int p, xy pos, unit_t* tg, const unit_type_t* tt, bool q) {
		if (cmdlog) { log_head(p, 'D'); fprintf(cmdlog, " %d %d %d %d %d\n", pos.x, pos.y, tg ? (int)tg->index : -1, tt ? (int)tt->id : -1, (int)q); }
		return action_functions::action_default_order(p, pos, tg, tt, q);
	}
	bool action_order(int p, const order_type_t* o, xy pos, unit_t* tg, const unit_type_t* tt, bool q) {
		if (cmdlog) { log_head(p, 'O'); fprintf(cmdlog, " %d %d %d %d %d %d\n", (int)o->id, pos.x, pos.y, tg ? (int)tg->index : -1, tt ? (int)tt->id : -1, (int)q); }
		return action_functions::action_order(p, o, pos, tg, tt, q);
	}
	bool action_morph(int p, const unit_type_t* t) {
		if (cmdlog) { log_head(p, 'M'); fprintf(cmdlog, " %d\n", (int)t->id); }
		return action_functions::action_morph(p, t);
	}

	bool idle(const unit_t* u) const {
		auto id = u->order_type->id;
		return id == Orders::PlayerGuard || id == Orders::Guard || id == Orders::Nothing;
	}
	int free_supply_half(int p, size_t race) const { return (st.supply_available[p][race] - st.supply_used[p][race]).raw_value; }
	template<typename F> bool act(int kind, F&& f) { ++actions_try; ++ktry[kind]; bool r = f(); actions_ok += r; kok[kind] += r; return r; }

	// Scan rings of tiles around `base`; first placeable spot wins.  Uses can_place_building + action_build.
	bool try_build(int p, unit_t* worker, Orders order, UnitTypes ut, xy base, int r0, int r1) {
		const unit_type_t* t = get_unit_type(ut);
		int cx = base.x / 32, cy = base.y / 32;
		int mw = (int)game_st.map_tile_width, mh = (int)game_st.map_tile_height;
		for (int r = r0; r <= r1; ++r) {
			for (int dy = -r; dy <= r; ++dy) {
				int step = (dy == -r || dy == r) ? 1 : 2 * r;
				for (int dx = -r; dx <= r; dx += step) {
					int tx = cx + dx - 2, ty = cy + dy - 1;
					if (tx < 0 || ty < 0 || tx + 4 > mw || ty + 3 > mh) continue;
					xy pos(32 * tx + t->placement_size.x / 2, 32 * ty + t->placement_size.y / 2);
					if (!can_place_building(worker, p, t, pos, false, false)) continue;
					action_select(p, worker);
					return act(2, [&] { return action_build(p, get_order_type(order), t, {(size_t)tx, (size_t)ty}); });
				}
			}
		}
		return false;
	}

	void think(int p, int enemy, race_t race) {
		Brain& b = brain[p];
		const int frame = st.current_frame;
		const size_t ridx = (size_t)race;
		const bool terran = race == race_t::terran, zerg = race == race_t::zerg;
		if (!terran && !zerg) return;
		const UnitTypes T_WORKER = terran ? UnitTypes::Terran_SCV : UnitTypes::Zerg_Drone;
		const UnitTypes T_ARMY = terran ? UnitTypes::Terran_Marine : UnitTypes::Zerg_Zergling;

		std::vector<unit_t*> idle_workers, workers, idle_army, larvae, depots, barracks;
		int pool = 0, pool_done = 0, depot_n = 0, depot_done = 0, depot_building = 0, rax_n = 0, hatch_n = 0, army = 0;
		for (unit_t* u : ptr(st.player_units[p])) {
			if (unit_dead(u)) continue;
			auto id = u->unit_type->id;
			bool done = u_completed(u);
			if (ut_worker(u->unit_type)) { workers.push_back(u); if (idle(u)) idle_workers.push_back(u); }
			else if (ut_building(u->unit_type)) {
				if (ut_resource_depot(u->unit_type)) { depots.push_back(u); ++hatch_n; }
				if (id == UnitTypes::Zerg_Spawning_Pool) { ++pool; pool_done += done; }
				if (id == UnitTypes::Terran_Supply_Depot) { ++depot_n; depot_done += done; depot_building += !done; }
				if (id == UnitTypes::Terran_Barracks) { ++rax_n; if (done) barracks.push_back(u); }
			}
			else if (id == UnitTypes::Zerg_Larva) { if (done) larvae.push_back(u); }
			else if (id == T_ARMY) { ++army; if (idle(u)) idle_army.push_back(u); }
		}
		if (depots.empty()) return;
		unit_t* home = depots[0];
		xy hpos = home->sprite->position;

		// --- mining: idle workers -> one of the 8 nearest mineral fields
		std::vector<std::pair<int, unit_t*>> mins;
		for (unit_t* n : ptr(st.visible_units)) {
			if (!unit_is_mineral_field(n->unit_type)) continue;
			int dx = n->sprite->position.x - hpos.x, dy = n->sprite->position.y - hpos.y;
			mins.push_back({dx * dx + dy * dy, n});
		}
		std::sort(mins.begin(), mins.end(), [](auto& a, auto& b) { return a.first != b.first ? a.first < b.first : a.second->index < b.second->index; });
		for (size_t i = 0; i < idle_workers.size() && !mins.empty(); ++i) {
			unit_t* m = mins[i % std::min<size_t>(8, mins.size())].second;
			action_select(p, idle_workers[i]);
			act(0, [&] { return action_default_order(p, m->sprite->position, m, nullptr, false); });
		}

		int minerals = st.current_minerals[p];
		int free_half = free_supply_half(p, ridx);
		auto pick_builder = [&]() -> unit_t* {
			if (!idle_workers.empty()) return idle_workers.back();
			return workers.empty() ? nullptr : workers.back();
		};

		if (terran) {
			for (unit_t* cc : depots) {
				if (!u_completed(cc) || !cc->build_queue.empty()) continue;
				if ((int)workers.size() >= 18 * (int)depots.size()) break;
				action_select(p, cc);
				act(1, [&] { return action_train(p, get_unit_type(T_WORKER)); });
			}
			if (free_half <= 8 && depot_building == 0 && minerals >= 100 && frame - b.last_build > 200) {
				if (unit_t* w = pick_builder()) { if (try_build(p, w, Orders::PlaceBuilding, UnitTypes::Terran_Supply_Depot, hpos, 5, 14)) b.last_build = frame; }
			} else if (depot_done > 0 && rax_n < 4 && minerals >= 150 && frame - b.last_build > 200) {
				if (unit_t* w = pick_builder()) { if (try_build(p, w, Orders::PlaceBuilding, UnitTypes::Terran_Barracks, hpos, 5, 14)) b.last_build = frame; }
			}
			for (unit_t* rx : barracks) {
				if (rx->build_queue.size() >= 2) continue;
				action_select(p, rx);
				act(1, [&] { return action_train(p, get_unit_type(T_ARMY)); });
			}
		} else {
			// larva morphs: overlord if supply tight, drones early, zerglings once the pool is done
			for (unit_t* lv : larvae) {
				UnitTypes want;
				if (free_half <= 8 && frame - b.last_overlord > 250) want = UnitTypes::Zerg_Overlord;
				else if (!pool_done && (int)workers.size() < 11) want = T_WORKER;
				else if (pool_done && (int)workers.size() < std::min(24, 8 * hatch_n + 6)) want = T_WORKER;
				else if (pool_done) want = T_ARMY;
				else continue;
				action_select(p, lv);
				if (act(3, [&] { return action_morph(p, get_unit_type(want)); })) {
					if (want == UnitTypes::Zerg_Overlord) b.last_overlord = frame;
					minerals = st.current_minerals[p];
					free_half = free_supply_half(p, ridx);
				}
			}
			if (!pool && minerals >= 200 && workers.size() >= 8 && frame - b.last_build > 300) {
				if (unit_t* w = pick_builder()) { if (try_build(p, w, Orders::DroneStartBuild, UnitTypes::Zerg_Spawning_Pool, hpos, 4, 12)) b.last_build = frame; }
			} else if (pool && hatch_n < 4 && minerals >= 300 && frame - b.last_hatch > 600) {
				if (unit_t* w = pick_builder()) { if (try_build(p, w, Orders::DroneStartBuild, UnitTypes::Zerg_Hatchery, hpos, 6, 14)) b.last_hatch = frame; }
			}
		}

		// --- attack: once 16 combat units exist, everything idle attack-moves to the enemy start
		if (army >= 16) b.attacking = true;
		if (b.attacking && !idle_army.empty()) {
			xy target = game_st.start_locations[enemy];
			for (size_t i = 0; i < idle_army.size(); i += 12) {
				std::vector<unit_t*> grp(idle_army.begin() + i, idle_army.begin() + std::min(idle_army.size(), i + 12));
				action_select(p, grp);
				act(4, [&] { return action_order(p, get_order_type(Orders::AttackMove), target, nullptr, nullptr, false); });
			}
		}
	}

	uint64_t checksum() const {
		Fnv f;
		f.add(st.current_frame); f.add(st.lcg_rand_state); f.add(st.total_random_counts);
		for (int p = 0; p < 12; ++p) { f.add(st.current_minerals[p]); f.add(st.current_gas[p]); f.add(st.building_counts[p]); f.add(st.non_building_counts[p]); }
		std::vector<const unit_t*> us;
		for (const unit_t* u : ptr(st.visible_units)) us.push_back(u);
		for (const unit_t* u : ptr(st.hidden_units)) us.push_back(u);
		std::sort(us.begin(), us.end(), [](auto* a, auto* b) { return a->index < b->index; });
		for (const unit_t* u : us) {
			f.add(u->index); f.add((uint64_t)u->unit_type->id); f.add(u->owner);
			f.add((uint32_t)u->sprite->position.x); f.add((uint32_t)u->sprite->position.y);
			f.add((uint64_t)(int64_t)u->hp.raw_value); f.add((uint64_t)u->order_type->id);
		}
		f.add(us.size());
		return f.h;
	}
};

// ------------------------------------------------------------------ golden trace (docs/golden_trace.md): full-game parity harness
// Same 12-word record as bw_sim::hash::trace_record.  The hash and the text dump (used to name the first differing
// field on divergence) come from one word list per unit.
struct Golden {
	FILE* dump = nullptr;    // text dump for this frame (null = hash only)
	static constexpr uint32_t NIL = 0xFFFF;
	static uint32_t fnv(uint32_t h, uint32_t w) { return (h ^ w) * 0x01000193u; }
	std::vector<uint32_t> line;
	void emit(const char* tag, const char* tag2, uint32_t id) {
		if (!dump) return;
		fprintf(dump, "%s %s %u", tag, tag2, id);
		for (uint32_t w : line) fprintf(dump, " %u", w);
		fprintf(dump, "\n");
	}
	static uint32_t slot_of(size_t index, size_t cap) { return index == 0 ? 0 : (uint32_t)(cap - index); }
	static uint32_t unit_slot(const unit_t* u) { return u ? slot_of(u->index, 1700) : NIL; }
	void unit_words(const unit_t* u, std::vector<uint32_t>& w) {
		w.clear();
		auto A = [&](uint32_t v) { w.push_back(v); };
		A(unit_slot(u)); A((uint32_t)u->unit_type->id); A((uint32_t)u->owner); A((uint32_t)u->order_type->id); A((uint32_t)u->order_state);
		A((uint32_t)u->main_order_timer); A((uint32_t)u->order_process_timer);
		A(u->secondary_order_type ? (uint32_t)u->secondary_order_type->id : NIL);
		A((uint32_t)u->secondary_order_state); A((uint32_t)u->secondary_order_timer); A((uint32_t)u->movement_state);
		A((uint32_t)u->exact_position.x.raw_value); A((uint32_t)u->exact_position.y.raw_value);
		A((uint32_t)u->velocity.x.raw_value); A((uint32_t)u->velocity.y.raw_value);
		A((uint32_t)(uint8_t)u->heading.raw_value); A((uint32_t)u->current_speed.raw_value);
		A((uint32_t)u->hp.raw_value); A((uint32_t)u->shield_points.raw_value); A((uint32_t)u->energy.raw_value);
		A((uint32_t)u->ground_weapon_cooldown); A((uint32_t)u->air_weapon_cooldown); A((uint32_t)u->spell_cooldown); A((uint32_t)u->status_flags);
		if (!u->path) A(NIL); else { A((uint32_t)u->path->state_flags); A((uint32_t)u->path->next.x); A((uint32_t)u->path->next.y); }
		A((uint32_t)u->unit_finder_bounding_box.from.x); A((uint32_t)u->unit_finder_bounding_box.from.y);
		A((uint32_t)u->unit_finder_bounding_box.to.x); A((uint32_t)u->unit_finder_bounding_box.to.y);
		if (!u->sprite) A(NIL);
		else {
			for (const image_t* im : ptr(u->sprite->images)) {
				A((uint32_t)im->image_type->id); A((uint32_t)im->iscript_state.program_counter); A((uint32_t)im->iscript_state.wait);
				A((uint32_t)im->frame_index); A((uint32_t)im->offset.x); A((uint32_t)im->offset.y);
			}
			A(0xFFFFFFFEu);
		}
	}
	static uint32_t hash_words(const std::vector<uint32_t>& w) { uint32_t h = 0x811c9dc5u; for (uint32_t x : w) h = fnv(h, x); return h; }
	template<typename L> void walk(const L& l, const char* name, uint32_t& h, uint32_t& n) {
		std::vector<uint32_t> w;
		for (const unit_t* u : ptr(l)) {
			unit_words(u, w); h = fnv(h, hash_words(w)); ++n;
			if (dump) { line.assign(w.begin() + 1, w.end()); emit("U", name, w[0]); }
		}
	}
	void record(const state& st, uint32_t out[12]) {
		out[0] = (uint32_t)st.current_frame; out[1] = st.lcg_rand_state; out[2] = (uint32_t)st.total_random_counts;
		if (dump) fprintf(dump, "F %u %u %u\n", out[0], out[1], out[2]);
		uint32_t h = 0x811c9dc5u;
		for (int p = 0; p < 12; ++p) {
			line.clear();
			line.push_back((uint32_t)st.current_minerals[p]); line.push_back((uint32_t)st.current_gas[p]);
			for (int i = 0; i < 3; ++i) { line.push_back((uint32_t)st.supply_used[p][i].raw_value); line.push_back((uint32_t)st.supply_available[p][i].raw_value); }
			for (int i = 0; i < 61; ++i) line.push_back((uint32_t)st.upgrade_levels[p][(UpgradeTypes)i]);
			for (int i = 0; i < 44; ++i) line.push_back(st.tech_researched[p][(TechTypes)i] ? 1u : 0u);
			for (uint32_t w : line) h = fnv(h, w);
			emit("P", "-", (uint32_t)p);
		}
		out[3] = h;
		h = 0x811c9dc5u; uint32_t nv = 0, nh = 0, nd = 0;
		walk(st.visible_units, "vis", h, nv); walk(st.hidden_units, "hid", h, nh); walk(st.dead_units, "dead", h, nd);
		out[4] = h; out[7] = nv; out[8] = nh; out[9] = nd;
		h = 0x811c9dc5u; uint32_t nb = 0;
		for (const bullet_t* b : ptr(st.active_bullets)) {
			line.clear();
			line.push_back(slot_of(b->index, 100)); line.push_back((uint32_t)b->bullet_state);
			line.push_back((uint32_t)b->position.x); line.push_back((uint32_t)b->position.y);
			line.push_back(unit_slot(b->bullet_target)); line.push_back((uint32_t)b->weapon_type->id); line.push_back((uint32_t)b->remaining_time);
			for (uint32_t w : line) h = fnv(h, w);
			line.erase(line.begin());
			emit("B", "-", slot_of(b->index, 100)); ++nb;
		}
		out[5] = h; out[10] = nb;
		uint32_t nt = 0; for (const thingy_t* t : ptr(st.active_thingies)) { (void)t; ++nt; }
		out[11] = nt;
		out[6] = 0;
		if (st.current_frame % 8 == 0) {
			h = 0x811c9dc5u;
			size_t n = st.game->map_tile_width * st.game->map_tile_height;
			for (size_t i = 0; i < n; ++i) { h = fnv(h, st.tiles[i].visible); h = fnv(h, st.tiles[i].explored); h = fnv(h, st.tiles[i].flags); }
			out[6] = h;
		}
	}
};

// Parity recorder: attached to Slot::play via Slot::rec; the policy itself is untouched.
struct Recorder {
	Golden gold;
	std::vector<uint32_t> words;     // 12 per frame, frame 0 first
	int dump_a = -1, dump_b = -1;    // text-dump frames dump_a..dump_b (inclusive)
	FILE* dump = nullptr;
	void frame(const state& st) {
		uint32_t r[12];
		gold.dump = (dump && st.current_frame >= dump_a && st.current_frame <= dump_b) ? dump : nullptr;
		gold.record(st, r);
		words.insert(words.end(), r, r + 12);
	}
};

// ------------------------------------------------------------------ one game slot (state + snapshot)
struct GameResult { uint64_t final_hash = 0; int frames = 0; uint64_t checksum = 0; int units[2] = {0, 0}, blds[2] = {0, 0}; int minerals[2] = {0, 0}; uint64_t act_ok = 0, act_try = 0; double sec = 0; };

static std::vector<uint8_t> read_file(const std::string& fn) {
	std::ifstream f(fn, std::ios::binary);
	if (!f) error("cannot open %s", fn);
	return std::vector<uint8_t>((std::istreambuf_iterator<char>(f)), std::istreambuf_iterator<char>());
}
static bool ends_with(const std::string& s, const char* x) { size_t n = strlen(x); return s.size() >= n && s.compare(s.size() - n, n, x) == 0; }

struct Slot {
	const global_state* gs;
	const Cfg& cfg;
	std::unique_ptr<game_state> game;
	std::unique_ptr<state> st;
	std::unique_ptr<state> snap;
	action_state ast;
	std::unique_ptr<Bot> bot;
	bool micro = false;   // micro scenario: no melee setup, no starting units, 12 marines vs 12 zerglings spawned directly
	std::array<race_t, 2> race{race_t::terran, race_t::zerg};
	int slot[2] = {0, 1};
	Recorder* rec = nullptr;   // parity recorder (null in benchmarks)

	Slot(const global_state* gs, const Cfg& cfg) : gs(gs), cfg(cfg) {}

	// Fresh map load + melee setup (this is the "reload the map" cost).  Takes a post-load snapshot.
	void load() {
		snap.reset(); bot.reset(); st.reset(); game.reset();
		game = std::make_unique<game_state>();
		st = std::make_unique<state>();
		st->global = gs; st->game = game.get();
		ast = action_state();
		game_load_functions lf(*st);
		auto setup = [&]() {
			if (!micro) {
				lf.setup_info.victory_condition = 1;   // melee: Melee.trg + starting units + resource_type
				lf.setup_info.starting_units = 2;
				lf.setup_info.resource_type = 1;
				lf.setup_info.starting_minerals = 50;
			}  // micro: all-zero setup_info = "use map settings": no Melee.trg (no defeat triggers), no starting units
			int n = 0;
			for (int i = 0; i < 12; ++i) {
				auto& pl = st->players[i];
				if (pl.controller == player_t::controller_open || pl.controller == player_t::controller_computer) {
					if (n < 2) {
						pl.controller = player_t::controller_occupied;
						char c = micro ? "tz"[n] : n < (int)cfg.races.size() ? cfg.races[n] : 't';
						pl.race = c == 'z' ? race_t::zerg : c == 'p' ? race_t::protoss : race_t::terran;
						race[n] = pl.race; slot[n] = i; ++n;
					} else pl.controller = player_t::controller_inactive;
				}
			}
			if (n < 2) error("map has fewer than 2 open/computer player slots");
			st->lcg_rand_state = 0;  // load-time seed is fixed; per-game seed is applied after reset()
		};
		if (ends_with(cfg.map, ".chk")) { auto d = read_file(cfg.map); lf.load_map_data(d.data(), d.size(), setup); }
		else lf.load_map_file(cfg.map, setup);
		if (micro) {
			// 12 Marines (slot0) vs 12 Zerglings (slot1), fixed positions around player 0's start location C:
			// marines in a 4x3 grid (20 px pitch) at C + (0..60, -20..20); zerglings in a 4x3 grid (16 px pitch) at C + (300.., ..).
			xy C = lf.game_st.start_locations[slot[0]];
			for (int i = 0; i < 12; ++i) {
				// scenario wraith_muta: 12 Wraiths vs 12 Mutalisks, same grids (air units, no ground pathing/collision)
				bool air = cfg.scenario == "wraith_muta";
				if (!lf.create_initial_unit(lf.get_unit_type(air ? UnitTypes::Terran_Wraith : UnitTypes::Terran_Marine), xy(C.x + (i % 4) * 20, C.y - 20 + (i / 4) * 20), slot[0])) error("micro: player-0 spawn failed");
				if (!lf.create_initial_unit(lf.get_unit_type(air ? UnitTypes::Zerg_Mutalisk : UnitTypes::Zerg_Zergling), xy(C.x + 300 + (i % 4) * 16, C.y - 16 + (i / 4) * 16), slot[1])) error("micro: player-1 spawn failed");
			}
		}
		snap = std::make_unique<state>(copy_state(*st));
		bot = std::make_unique<Bot>(*st, ast);
	}
	// Restore post-load snapshot (the "reset" cost).  Restores `state`; game_state is immutable-per-map & kept.
	void reset(uint32_t seed) {
		*st = copy_state(*snap);
		st->lcg_rand_state = seed;
		ast = action_state();
		bot = std::make_unique<Bot>(*st, ast);
	}
	GameResult play() {
		GameResult r;
		auto t0 = Clock::now();
		int f = 0;
		const int K = cfg.K;
		if (rec) rec->frame(*st);   // frame 0
		for (; f < cfg.frames; ++f) {
			int m = st->current_frame % K;
			if (m == 0) bot->think(slot[0], slot[1], race[0]);
			else if (m == K / 2) bot->think(slot[1], slot[0], race[1]);
			bot->next_frame();
			if (rec) rec->frame(*st);
			{ int cf = st->current_frame; if (cfg.log_checkpoints && (cf == 3000 || cf == 10000 || cf == 14400 || cf == 20000)) {
				printf("CKPT frame=%d p0(race=%d): units=%d bldgs=%d min=%d | p1: units=%d bldgs=%d min=%d\n", cf, (int)race[0],
					st->non_building_counts[slot[0]], st->building_counts[slot[0]], st->current_minerals[slot[0]],
					st->non_building_counts[slot[1]], st->building_counts[slot[1]], st->current_minerals[slot[1]]); } }
			if ((f & 63) == 63 && st->current_frame > 200 && (st->building_counts[slot[0]] == 0 || st->building_counts[slot[1]] == 0)) { ++f; break; }
		}
		r.sec = secs(t0, Clock::now());
		r.frames = f; r.checksum = bot->checksum();
		for (int i = 0; i < 2; ++i) { r.units[i] = st->non_building_counts[slot[i]]; r.blds[i] = st->building_counts[slot[i]]; r.minerals[i] = st->current_minerals[slot[i]]; }
		r.act_ok = bot->actions_ok; r.act_try = bot->actions_try;
		return r;
	}
};

// ------------------------------------------------------------------ micro scenario + golden trace
// Trace format: see docs/golden_trace.md.  Per unit: kRecWords little-endian int32 words.
static const int kRecWords = 28;
struct Trace { std::vector<int32_t> words; uint32_t frames = 0; };

static void record_frame(Bot& bot, const state& st, Trace* tr, uint64_t& hash_out, int s0, int s1) {
	// only the combatants: map-neutral units (minerals, geysers, critters) are excluded
	std::vector<const unit_t*> us;
	for (const unit_t* u : ptr(st.visible_units)) if (u->owner == s0 || u->owner == s1) us.push_back(u);
	for (const unit_t* u : ptr(st.hidden_units)) if (u->owner == s0 || u->owner == s1) us.push_back(u);
	std::sort(us.begin(), us.end(), [](auto* a, auto* b) { return a->index < b->index; });
	Fnv h; h.add(st.current_frame); h.add(st.lcg_rand_state);
	size_t head = 0;
	if (tr) { head = tr->words.size(); tr->words.resize(head + 5); }
	for (const unit_t* u : us) {
		const image_t* im = u->sprite ? u->sprite->main_image : nullptr;
		int32_t w[kRecWords] = {
			(int32_t)u->index, (int32_t)u->unit_type->id, u->owner, u->sprite->position.x, u->sprite->position.y,
			(int32_t)u->exact_position.x.raw_value, (int32_t)u->exact_position.y.raw_value,
			(int32_t)u->velocity.x.raw_value, (int32_t)u->velocity.y.raw_value, (int32_t)(uint8_t)u->heading.raw_value,
			(int32_t)u->hp.raw_value, (int32_t)u->shield_points.raw_value,
			(int32_t)u->order_type->id, u->order_state, u->main_order_timer, u->ground_weapon_cooldown, u->air_weapon_cooldown,
			im ? (int32_t)im->iscript_state.program_counter : -1, im ? im->iscript_state.wait : -1, im ? im->iscript_state.animation : -1,
			im ? (int32_t)im->frame_index : -1, im ? (int32_t)im->frame_index_base : -1,
			(int32_t)u->status_flags, u->movement_flags, (int32_t)u->current_speed.raw_value,
			u->order_target.unit ? (int32_t)u->order_target.unit->index : -1, u->order_target.pos.x, u->order_target.pos.y };
		for (int i = 0; i < kRecWords; ++i) h.add((uint32_t)w[i]);
		if (tr) tr->words.insert(tr->words.end(), w, w + kRecWords);
	}
	hash_out = h.h;
	if (tr) {
		tr->words[head] = st.current_frame; tr->words[head + 1] = (int32_t)st.lcg_rand_state;
		tr->words[head + 2] = (int32_t)(uint32_t)h.h; tr->words[head + 3] = (int32_t)(uint32_t)(h.h >> 32); tr->words[head + 4] = (int32_t)us.size();
		++tr->frames;
	}
}

// Runs the micro game from the reset state.  Orders at frame 0: both sides select all 12 units and attack-move onto the other group.
static GameResult play_micro(Slot& s, Trace* tr, int max_frames) {
	GameResult r; auto t0 = Clock::now();
	Bot& b = *s.bot; state& st = *s.st;
	for (int p = 0; p < 2; ++p) {
		std::vector<unit_t*> us;
		for (unit_t* u : ptr(st.player_units[s.slot[p]])) us.push_back(u);
		std::sort(us.begin(), us.end(), [](auto* a, auto* c) { return a->index < c->index; });
		xy tgt = {0, 0};
		for (unit_t* u : ptr(st.player_units[s.slot[1 - p]])) { tgt = u->sprite->position; break; }
		b.action_select(s.slot[p], us);
		b.action_order(s.slot[p], b.get_order_type(Orders::AttackMove), tgt, nullptr, nullptr, false);
	}
	uint64_t h = 0; Fnv all;
	if (tr) record_frame(b, st, tr, h, s.slot[0], s.slot[1]);      // frame 0 = state after orders, before the first next_frame()
	int f = 0;
	for (; f < max_frames; ++f) {
		b.next_frame();
		if (tr) record_frame(b, st, tr, h, s.slot[0], s.slot[1]);
		else if ((f & 15) == 15) { record_frame(b, st, nullptr, h, s.slot[0], s.slot[1]); all.add(h); }
		if (st.non_building_counts[s.slot[0]] == 0 || st.non_building_counts[s.slot[1]] == 0) { ++f; break; }
	}
	r.sec = secs(t0, Clock::now()); r.frames = f;
	record_frame(b, st, nullptr, h, s.slot[0], s.slot[1]); all.add(h);
	r.checksum = all.h; r.final_hash = h;
	for (int i = 0; i < 2; ++i) r.units[i] = st.non_building_counts[s.slot[i]];
	return r;
}

static int mode_micro(const Cfg& cfg, const global_state* g) {
	// 1) golden trace: game 0, seed cfg.seed, single thread.
	{
		Slot s(g, cfg); s.micro = true; s.load(); s.reset(cfg.seed);
		if (cfg.scenario != "wraith_muta" && cfg.scenario != "mvz") error("unknown --scenario %s", cfg.scenario);
		Trace tr; auto r = play_micro(s, &tr, 2000);
		FILE* f = fopen(cfg.trace.c_str(), "wb");
		if (!f) error("cannot write trace %s (mkdir -p data/golden)", cfg.trace);
		const char magic[8] = {'B','W','G','T','0','0','0','1'};
		uint32_t hdr[4] = {(uint32_t)kRecWords, tr.frames, cfg.seed, 0};
		fwrite(magic, 1, 8, f); fwrite(hdr, 4, 4, f);
		fwrite(tr.words.data(), 4, tr.words.size(), f); fclose(f);
		uint64_t fh; { Trace dummy; (void)dummy; } record_frame(*s.bot, *s.st, nullptr, fh, s.slot[0], s.slot[1]);
		printf("TRACE file=%s frames_recorded=%u bytes=%zu sim_frames=%d survivors=marines:%d zerglings:%d final_state_hash=%016llx\n", cfg.trace.c_str(), tr.frames,
			(size_t)(24 + tr.words.size() * 4), r.frames, r.units[0], r.units[1], (unsigned long long)fh);
	}
	// 1b) 64 seeds (lcg start only; positions fixed): final-state hash per seed, for lane-wise GPU verification.
	{
		std::string fn = cfg.trace.substr(0, cfg.trace.size() - 4) + "_seeds.txt";
		Slot s(g, cfg); s.micro = true; s.load();
		FILE* f = fopen(fn.c_str(), "w");
		if (!f) error("cannot write %s", fn);
		fprintf(f, "# seed final_frame_hash(fnv1a64 of frame,lcg,per-unit records; see golden_trace.md) frames_run survivors_p0 survivors_p1\n");
		for (uint32_t sd = 1; sd <= 64; ++sd) {
			s.reset(sd); auto r = play_micro(s, nullptr, 2000);
			fprintf(f, "%u %016llx %d %d %d\n", sd, (unsigned long long)r.final_hash, r.frames, r.units[0], r.units[1]);
		}
		fclose(f); printf("SEEDS file=%s\n", fn.c_str());
	}
	// 2) timing: `games` games, seeds seed..seed+games-1, over `threads` threads (game i on thread i%T), each thread restores its snapshot per game.
	const int T = cfg.threads, G = cfg.games;
	std::vector<GameResult> res(G); std::vector<int> th_frames(T, 0);
	std::atomic<int> ready{0}; std::atomic<bool> go{false}; std::vector<std::thread> th;
	for (int t = 0; t < T; ++t) th.emplace_back([&, t] {
		try {
			Slot s(g, cfg); s.micro = true; s.load();
			++ready; while (!go.load()) std::this_thread::yield();
			for (int i = t; i < G; i += T) { s.reset(cfg.seed + i); res[i] = play_micro(s, nullptr, 2000); }
		} catch (std::exception& e) { fprintf(stderr, "thread %d: %s\n", t, e.what()); exit(2); }
	});
	while (ready.load() < T) std::this_thread::sleep_for(std::chrono::milliseconds(2));
	auto w0 = Clock::now(); go = true;
	for (auto& x : th) x.join();
	double wall = secs(w0, Clock::now());
	double frames = 0; Fnv all;
	for (auto& r : res) { frames += r.frames; all.add(r.checksum); }
	printf("RESULT mode=micro threads=%d games=%d frames=%.0f wall_sec=%.4f agg_fps=%.1f fps_per_thread=%.1f games_per_sec=%.1f avg_frames_per_game=%.1f combined_checksum=%016llx game0_checksum=%016llx\n",
		T, G, frames, wall, frames / wall, frames / wall / T, G / wall, frames / G, (unsigned long long)all.h, (unsigned long long)res[0].checksum);
	return 0;
}

static std::unique_ptr<global_state> load_global(const Cfg& cfg) {
	auto g = std::make_unique<global_state>();
	global_init(*g, data_loading::data_files_directory(cfg.data));
	return g;
}

static void print_game(const char* tag, int idx, uint32_t seed, const GameResult& r) {
	printf("GAME %s idx=%d seed=%u frames=%d sec=%.4f fps=%.1f checksum=%016llx units=%d/%d bldgs=%d/%d minerals=%d/%d actions=%llu/%llu\n",
		tag, idx, seed, r.frames, r.sec, r.frames / r.sec, (unsigned long long)r.checksum, r.units[0], r.units[1], r.blds[0], r.blds[1], r.minerals[0], r.minerals[1],
		(unsigned long long)r.act_ok, (unsigned long long)r.act_try);
}

static size_t heap_in_use() { malloc_statistics_t s; malloc_zone_statistics(nullptr, &s); return s.size_in_use; }

// ------------------------------------------------------------------ modes
static int mode_single(const Cfg& cfg, const global_state* g) {
	Slot s(g, cfg);
	auto t0 = Clock::now(); s.load(); double load = secs(t0, Clock::now());
	printf("map_load_sec=%.4f\n", load);
	double tf = 0, tt = 0;
	for (int i = 0; i < cfg.games; ++i) {
		s.reset(cfg.seed + i);
		auto r = s.play();
		print_game("single", i, cfg.seed + i, r);
		tf += r.frames; tt += r.sec;
	}
	printf("ACTIONS mine=%llu/%llu train=%llu/%llu build=%llu/%llu morph=%llu/%llu attack=%llu/%llu (last game)\n",
		(unsigned long long)s.bot->kok[0], (unsigned long long)s.bot->ktry[0], (unsigned long long)s.bot->kok[1], (unsigned long long)s.bot->ktry[1],
		(unsigned long long)s.bot->kok[2], (unsigned long long)s.bot->ktry[2], (unsigned long long)s.bot->kok[3], (unsigned long long)s.bot->ktry[3],
		(unsigned long long)s.bot->kok[4], (unsigned long long)s.bot->ktry[4]);
	printf("RESULT mode=single threads=1 games=%d frames=%.0f sec=%.4f fps=%.1f\n", cfg.games, tf, tt, tf / tt);
	// determinism: reload from scratch, replay game 0, compare
	Slot s2(g, cfg); s2.load(); s2.reset(cfg.seed); auto a = s2.play();
	s.reset(cfg.seed); auto b = s.play();
	printf("DETERMINISM fresh_load_vs_restore=%s %016llx %016llx\n", a.checksum == b.checksum ? "MATCH" : "MISMATCH", (unsigned long long)a.checksum, (unsigned long long)b.checksum);
	return 0;
}

// record: one policy game with the command stream (`<out>.cmds`) and the golden trace (`<out>.bin`, "BWT1") written.
// `--dump A:B` additionally writes the text dump of frames A..B to `<out>.txt` (same lines as bwctl replay-cmds).
static int mode_record(const Cfg& cfg, const global_state* g) {
	if (cfg.out.empty()) { fprintf(stderr, "--out PREFIX required\n"); return 1; }
	Slot s(g, cfg); s.load(); s.reset(cfg.seed);
	Recorder rec; s.rec = &rec;
	FILE* cl = fopen((cfg.out + ".cmds").c_str(), "w");
	if (!cl) error("cannot write %s.cmds", cfg.out);
	s.bot->cmdlog = cl;
	if (cfg.dump_a >= 0) { rec.dump_a = cfg.dump_a; rec.dump_b = cfg.dump_b; rec.dump = fopen((cfg.out + ".txt").c_str(), "w"); }
	auto r = s.play();
	fprintf(cl, "END %d\n", r.frames);
	fclose(cl); if (rec.dump) fclose(rec.dump);
	FILE* f = fopen((cfg.out + ".bin").c_str(), "wb");
	if (!f) error("cannot write %s.bin", cfg.out);
	uint32_t n = (uint32_t)(rec.words.size() / 12);
	fwrite("BWT1", 1, 4, f); fwrite(&n, 4, 1, f); fwrite(rec.words.data(), 4, rec.words.size(), f); fclose(f);
	print_game("record", 0, cfg.seed, r);
	printf("RECORD out=%s frames=%d records=%u slots=%d,%d\n", cfg.out.c_str(), r.frames, n, s.slot[0], s.slot[1]);
	return 0;
}

// dump-trg: the Melee.trg triggers OpenBW loads for the melee setup (types/params of every non-empty condition/action).
static int mode_dump_trg(const Cfg& cfg, const global_state* g) {
	Slot s(g, cfg); s.load();
	auto& gs = *s.game;
	printf("triggers=%zu\n", gs.triggers.size());
	int i = 0;
	for (auto& t : gs.triggers) {
		printf("T%d exec_flags=%x enabled:", i++, (unsigned)t.execution_flags);
		for (int k = 0; k < 28; ++k) if (t.enabled[k]) printf(" %d", k);
		printf("\n");
		for (auto& c : t.conditions) if (c.type) printf("  C type=%d loc=%u group=%u count=%u unit=%u num=%u extra=%u flags=%u\n", c.type, c.location, c.group, c.count_n, c.unit_id, c.num_n, c.extra_n, c.flags);
		for (auto& a : t.actions) if (a.type) printf("  A type=%d loc=%u str=%u snd=%u time=%u g=%u g2=%u extra=%u num=%u flags=%u\n", a.type, a.location, a.string_index, a.sound_index, a.time_n, a.group_n, a.group2_n, a.extra_n, a.num_n, a.flags);
	}
	return 0;
}

static int mode_scale(const Cfg& cfg, const global_state* g) {
	const int T = cfg.threads, G = cfg.games * T;      // games total = games-per-thread * T... see below
	std::vector<GameResult> res(G);
	std::vector<double> load_sec(T), play_sec(T);
	std::atomic<int> ready{0}; std::atomic<bool> go{false};
	std::vector<std::thread> th;
	for (int t = 0; t < T; ++t) th.emplace_back([&, t] {
		try {
			Slot s(g, cfg);
			auto t0 = Clock::now(); s.load(); load_sec[t] = secs(t0, Clock::now());
			++ready; while (!go.load()) std::this_thread::yield();
			auto p0 = Clock::now();
			for (int i = t; i < G; i += T) { s.reset(cfg.seed + i); res[i] = s.play(); }
			play_sec[t] = secs(p0, Clock::now());
		} catch (std::exception& e) { fprintf(stderr, "thread %d: %s\n", t, e.what()); exit(2); }
	});
	while (ready.load() < T) std::this_thread::sleep_for(std::chrono::milliseconds(2));
	auto w0 = Clock::now(); go = true;
	for (auto& x : th) x.join();
	double wall = secs(w0, Clock::now());
	double frames = 0; Fnv all;
	for (int i = 0; i < G; ++i) { print_game("scale", i, cfg.seed + i, res[i]); frames += res[i].frames; all.add(res[i].checksum); }
	printf("RESULT mode=scale threads=%d games=%d frames=%.0f wall_sec=%.4f agg_fps=%.1f fps_per_thread=%.1f combined_checksum=%016llx\n",
		T, G, frames, wall, frames / wall, frames / wall / T, (unsigned long long)all.h);
	return 0;
}

// replay-cmds: `--mode scale` without the policy. Game i feeds the commands recorded by `--mode record` for seed
// seed+i (<parity>/<races>_<seed+i>.cmds) through the same action calls at the same frame and order, steps to END and
// compares the final 12-word golden record. This is exactly the work of `bwctl bench-exact` on a full game.
struct Cmd { int frame, owner; char op; std::vector<int> a; };
struct Recording { std::vector<Cmd> cmds; int end = -1; std::vector<uint32_t> last; };

static Recording read_recording(const std::string& prefix, bool read_golden = true) {
	Recording r;
	std::ifstream f(prefix + ".cmds");
	if (!f) error("cannot open %s.cmds", prefix);
	std::string tok;
	while (f >> tok) {
		if (tok == "END") { f >> r.end; continue; }
		Cmd c; c.frame = atoi(tok.c_str()); std::string op; f >> c.owner >> op;
		c.op = op.empty() ? 0 : op[0];
		int n = c.op == 'S' ? -1 : c.op == 'T' || c.op == 'M' ? 1 : c.op == 'B' ? 4 : c.op == 'D' ? 5 : c.op == 'O' ? 6 : -2;
		if (n == -2) error("%s.cmds: unknown op %s", prefix, op);
		if (n == -1) { f >> n; if (!f || n < 0 || n > 12) error("%s.cmds: bad selection", prefix); }
		c.a.resize(n);
		for (int& v : c.a) f >> v;
		if (!f) error("%s.cmds: truncated command", prefix);
		r.cmds.push_back(std::move(c));
	}
	if (r.end < 0) error("%s.cmds: no END line", prefix);
	if (!read_golden) return r;
	auto d = read_file(prefix + ".bin");
	if (d.size() != 8 + (size_t)(r.end + 1) * 48 || memcmp(d.data(), "BWT1", 4)) error("%s.bin: not the trace of this recording", prefix);
	r.last.resize(12);
	memcpy(r.last.data(), d.data() + 8 + (size_t)r.end * 48, 48);
	return r;
}

static void apply_cmd(Bot& b, const Cmd& c) {
	auto unit = [&](int i) -> unit_t* { return i < 0 ? nullptr : b.get_unit((size_t)i); };
	auto type = [&](int i) -> const unit_type_t* { return i < 0 ? nullptr : b.get_unit_type((UnitTypes)i); };
	const std::vector<int>& a = c.a;
	switch (c.op) {
	case 'S': { static_vector<unit_t*, 12> us; for (int i : a) us.push_back(unit(i)); b.action_select(c.owner, us); break; }
	case 'T': b.action_train(c.owner, type(a[0])); break;
	case 'B': b.action_build(c.owner, b.get_order_type((Orders)a[0]), type(a[1]), {(size_t)a[2], (size_t)a[3]}); break;
	case 'D': b.action_default_order(c.owner, xy(a[0], a[1]), unit(a[2]), type(a[3]), a[4] != 0); break;
	case 'O': b.action_order(c.owner, b.get_order_type((Orders)a[0]), xy(a[1], a[2]), unit(a[3]), type(a[4]), a[5] != 0); break;
	case 'M': b.action_morph(c.owner, type(a[0])); break;
	}
}

// Generate an independent frame-by-frame oracle for commands recorded by another policy.
static int mode_trace_cmds(const Cfg& cfg, const global_state* g) {
	if (cfg.out.empty()) error("--out PREFIX required");
	const auto r = read_recording(cfg.out, false);
	Slot s(g, cfg); s.load(); s.reset(cfg.seed);
	Bot& b = *s.bot;
	state& st = *s.st;
	Golden gold;
	std::unique_ptr<FILE, decltype(&fclose)> dump(nullptr, fclose);
	if (cfg.dump_a >= 0) {
		dump.reset(fopen((cfg.out + ".txt").c_str(), "w"));
		if (!dump) error("cannot write %s.txt", cfg.out);
	}
	std::ofstream out(cfg.out + ".bin", std::ios::binary);
	if (!out) error("cannot write %s.bin", cfg.out);
	const uint32_t count = r.end + 1;
	out.write("BWT1", 4);
	out.write(reinterpret_cast<const char*>(&count), sizeof(count));
	size_t ci = 0;
	for (int f = 0; f <= r.end; ++f) {
		uint32_t w[12];
		gold.dump = f >= cfg.dump_a && f <= cfg.dump_b ? dump.get() : nullptr;
		gold.record(st, w);
		out.write(reinterpret_cast<const char*>(w), sizeof(w));
		if (f == r.end) break;
		for (; ci < r.cmds.size() && r.cmds[ci].frame == f; ++ci) apply_cmd(b, r.cmds[ci]);
		b.next_frame();
	}
	out.close();
	if (!out || ci != r.cmds.size()) error("failed to trace all commands for %s", cfg.out);
	return 0;
}

static int mode_replay_cmds(const Cfg& cfg, const global_state* g) {
	const int T = cfg.threads, G = cfg.games * T;
	std::vector<Recording> recs;
	for (int i = 0; i < G; ++i) recs.push_back(read_recording(cfg.parity + "/" + cfg.races + "_" + std::to_string(cfg.seed + i)));
	std::vector<int> frames(G, 0), match(G, 0);
	std::vector<uint64_t> sums(G, 0);
	std::atomic<int> ready{0}; std::atomic<bool> go{false};
	std::vector<std::thread> th;
	for (int t = 0; t < T; ++t) th.emplace_back([&, t] {
		try {
			Slot s(g, cfg); s.load();
			++ready; while (!go.load()) std::this_thread::yield();
			for (int i = t; i < G; i += T) {
				const Recording& r = recs[i];
				s.reset(cfg.seed + i);
				Bot& b = *s.bot; state& st = *s.st;
				size_t ci = 0; int f = 0;
				for (; f < r.end; ++f) {
					for (; ci < r.cmds.size() && r.cmds[ci].frame <= f; ++ci) if (r.cmds[ci].frame == f) apply_cmd(b, r.cmds[ci]);
					b.next_frame();
				}
				Golden gold; uint32_t w[12]; gold.record(st, w);
				Fnv h; for (uint32_t x : w) h.add(x);
				frames[i] = f; sums[i] = h.h; match[i] = std::equal(w, w + 12, r.last.begin());
			}
		} catch (std::exception& e) { fprintf(stderr, "thread %d: %s\n", t, e.what()); exit(2); }
	});
	while (ready.load() < T) std::this_thread::sleep_for(std::chrono::milliseconds(2));
	auto w0 = Clock::now(); go = true;
	for (auto& x : th) x.join();
	double wall = secs(w0, Clock::now());
	double total = 0; int ok = 0; Fnv all;
	for (int i = 0; i < G; ++i) { total += frames[i]; ok += match[i]; all.add(sums[i]); }
	printf("RESULT mode=replay-cmds scenario=%s threads=%d games=%d frames=%.0f wall_sec=%.4f agg_fps=%.1f fps_per_thread=%.1f combined_checksum=%016llx golden_final=%d/%d\n",
		cfg.races.c_str(), T, G, total, wall, total / wall, total / wall / T, (unsigned long long)all.h, ok, G);
	return ok == G ? 0 : 3;
}

static int mode_snap(const Cfg& cfg, const global_state* g) {
	Slot s(g, cfg);
	auto t0 = Clock::now();
	for (int i = 0; i < std::max(3, cfg.reps / 10); ++i) s.load();
	double load = secs(t0, Clock::now()) / std::max(3, cfg.reps / 10);
	auto time_copy = [&](const char* name) {
		auto a = Clock::now();
		for (int i = 0; i < cfg.reps; ++i) { state c = copy_state(*s.st); (void)c; }
		double copy = secs(a, Clock::now()) / cfg.reps;
		auto b = Clock::now();
		for (int i = 0; i < cfg.reps; ++i) { *s.st = copy_state(*s.snap); }
		double restore = secs(b, Clock::now()) / cfg.reps;
		printf("SNAP %s copy_state_ms=%.4f restore_in_place_ms=%.4f\n", name, copy * 1e3, restore * 1e3);
		return restore;
	};
	// NB: restoring *snap into *st mutates st; time_copy on post-load state first.
	s.reset(cfg.seed);
	double r0 = time_copy("post_load");
	s.reset(cfg.seed);
	int saved = s.cfg.frames; const_cast<Cfg&>(cfg).frames = 2400; s.play(); const_cast<Cfg&>(cfg).frames = saved;
	// mid-game state (frame 2400): copy it, time it
	{
		auto a = Clock::now();
		for (int i = 0; i < cfg.reps; ++i) { state c = copy_state(*s.st); (void)c; }
		printf("SNAP mid_game_frame2400 copy_state_ms=%.4f\n", secs(a, Clock::now()) / cfg.reps * 1e3);
	}
	printf("RESULT mode=snap map_reload_ms=%.3f restore_post_load_ms=%.4f speedup_vs_reload=%.1fx\n", load * 1e3, r0 * 1e3, load / r0);
	return 0;
}

static int mode_mem(const Cfg& cfg, const global_state* g) {
	size_t h0 = heap_in_use();
	Slot s(g, cfg);
	s.game = std::make_unique<game_state>(); // placeholder so load() measures from a clean point
	s.load();
	size_t h1 = heap_in_use();
	size_t h2;
	{ state c = copy_state(*s.st); h2 = heap_in_use(); }
	size_t h3 = heap_in_use();
	s.reset(cfg.seed); s.play();
	size_t h4 = heap_in_use();
	{ state c = copy_state(*s.st); (void)c; }
	printf("MEM sizeof(state)=%zu sizeof(game_state)=%zu sizeof(unit_t)=%zu sizeof(sprite_t)=%zu sizeof(image_t)=%zu sizeof(order_t)=%zu sizeof(bullet_t)=%zu\n",
		sizeof(state), sizeof(game_state), sizeof(unit_t), sizeof(sprite_t), sizeof(image_t), sizeof(order_t), sizeof(bullet_t));
	printf("MEM heap_after_load_incl_snapshot=%zu\n", h1 - h0);
	printf("MEM one_extra_state_copy_post_load_bytes=%zu\n", h2 - h1);
	printf("MEM state_in_use_end_of_game_total=%zu (live game + snapshot + game_state)\n", h4 - h0);
	(void)h3;
	// per-game marginal state (excl. shared game_state): copy of end-of-game state
	size_t a = heap_in_use(); state c = copy_state(*s.st); size_t b = heap_in_use();
	printf("RESULT mode=mem bytes_per_state_post_load=%zu bytes_per_state_end_of_game=%zu game_state_plus_load_bytes=%zu\n", h2 - h1, b - a, h1 - h0 - (h2 - h1));
	(void)c;
	return 0;
}

// dump-regions: OpenBW's regions_create / generate_sight_values / calculate_unit_strengths results as a u32 stream.
// Format is mirrored by bw_data::regions::MapGeometry::dump_words (crates/bw-data/src/regions.rs); compare with cmp.
static int mode_dump_regions(const Cfg& cfg, const global_state* g) {
	if (cfg.out.empty()) { fprintf(stderr, "--out required\n"); return 1; }
	auto game = std::make_unique<game_state>();
	auto st = std::make_unique<state>();
	st->global = g; st->game = game.get();
	game_load_functions lf(*st);
	auto setup = [&]() {
		int n = 0;
		for (int i = 0; i < 12; ++i) {
			auto& pl = st->players[i];
			if (pl.controller == player_t::controller_open || pl.controller == player_t::controller_computer) {
				if (n < 2) { pl.controller = player_t::controller_occupied; pl.race = race_t::terran; ++n; }
				else pl.controller = player_t::controller_inactive;
			}
		}
		st->lcg_rand_state = 0;
	};
	lf.load_map_file(cfg.map, setup);
	auto& gs = *game;
	std::vector<uint32_t> o;
	auto P = [&](uint64_t v) { o.push_back((uint32_t)v); };
	size_t w = gs.map_tile_width, h = gs.map_tile_height;
	P(0x314e4752); P(w); P(h);
	P(w * h);
	for (size_t y = 0; y != h; ++y) for (size_t x = 0; x != w; ++x) P(gs.regions.tile_region_index[y * 256 + x]);
	auto& regs = gs.regions.regions;
	P(regs.size() * 20);
	std::vector<uint32_t> nb;
	for (auto& r : regs) {
		P(r.flags); P(r.index); P(r.tile_center.x); P(r.tile_center.y);
		P(r.tile_area.from.x); P(r.tile_area.from.y); P(r.tile_area.to.x); P(r.tile_area.to.y);
		P(r.center.x.raw_value); P(r.center.y.raw_value);
		P(r.area.from.x); P(r.area.from.y); P(r.area.to.x); P(r.area.to.y);
		P(r.tile_count); P(r.group_index);
		P(nb.size()); P(r.walkable_neighbors.size());
		for (auto* n : r.walkable_neighbors) nb.push_back((uint32_t)n->index);
		P(nb.size()); P(r.non_walkable_neighbors.size());
		for (auto* n : r.non_walkable_neighbors) nb.push_back((uint32_t)n->index);
	}
	P(nb.size()); for (auto v : nb) P(v);
	P(gs.regions.split_regions.size() * 3);
	for (auto& s : gs.regions.split_regions) { P(s.mask); P(s.a->index); P(s.b->index); }
	for (auto& c : gs.regions.contours) {
		P(c.size() * 5);
		for (auto& v : c) { P(v.v[0]); P(v.v[1]); P(v.v[2]); P(v.dir); P(v.flags); }
	}
	P(gs.sight_values.size() * 7);
	size_t nodes = 0;
	for (auto& s : gs.sight_values) { P(s.max_width); P(s.max_height); P(s.min_width); P(s.min_height); P(s.min_mask_size); P(s.ext_masked_count); P(s.maskdat.size()); nodes += s.maskdat.size(); }
	P(nodes * 5);
	for (auto& s : gs.sight_values) for (auto& n : s.maskdat) { P(n.prev); P(n.prev2); P(n.relative_tile_index); P(n.x); P(n.y); }
	P(228 * 2);
	for (int i = 0; i < 228; ++i) P(gs.unit_air_strength[(UnitTypes)i]);
	for (int i = 0; i < 228; ++i) P(gs.unit_ground_strength[(UnitTypes)i]);
	FILE* f = fopen(cfg.out.c_str(), "wb");
	if (!f) error("cannot write %s", cfg.out);
	fwrite(o.data(), 4, o.size(), f); fclose(f);
	printf("RESULT mode=dump-regions map=%s regions=%zu splits=%zu words=%zu\n", cfg.map.c_str(), regs.size(), gs.regions.split_regions.size(), o.size());
	return 0;
}

int main(int argc, char** argv) {
	Cfg cfg;
	for (int i = 1; i < argc; ++i) {
		std::string a = argv[i];
		auto val = [&]() -> std::string { if (i + 1 >= argc) { fprintf(stderr, "missing value for %s\n", a.c_str()); exit(1); } return argv[++i]; };
		if (a == "--data") cfg.data = val(); else if (a == "--map") cfg.map = val(); else if (a == "--mode") cfg.mode = val();
		else if (a == "--races") cfg.races = val(); else if (a == "--frames") cfg.frames = atoi(val().c_str()); else if (a == "--k") cfg.K = atoi(val().c_str());
		else if (a == "--games") cfg.games = atoi(val().c_str()); else if (a == "--threads") cfg.threads = atoi(val().c_str());
		else if (a == "--parity") cfg.parity = val();
		else if (a == "--out") cfg.out = val(); else if (a == "--trace") cfg.trace = val(); else if (a == "--scenario") cfg.scenario = val();
		else if (a == "--dump") { std::string v = val(); cfg.dump_a = atoi(v.c_str()); size_t c = v.find(':'); cfg.dump_b = c == std::string::npos ? cfg.dump_a : atoi(v.c_str() + c + 1); }
		else if (a == "--seed") cfg.seed = (uint32_t)atoll(val().c_str()); else if (a == "--reps") cfg.reps = atoi(val().c_str());
		else { fprintf(stderr, "usage: openbw_bench --data DIR --map FILE.scx [--mode single|scale|replay-cmds|trace-cmds|snap|mem] [--parity DIR] [--threads T] [--games N] [--frames F] [--k K] [--races tz] [--seed S] [--reps R]\n"); return 1; }
	}
	if (cfg.trace.empty()) cfg.trace = "data/golden/micro_" + cfg.scenario + ".bin";
	cfg.log_checkpoints = cfg.mode == "single";
	if (cfg.map.empty()) { fprintf(stderr, "--map required\n"); return 1; }
	try {
		auto t0 = Clock::now();
		auto g = load_global(cfg);
		printf("global_load_sec=%.4f data=%s map=%s frames=%d K=%d races=%s\n", secs(t0, Clock::now()), cfg.data.c_str(), cfg.map.c_str(), cfg.frames, cfg.K, cfg.races.c_str());
		if (cfg.mode == "single") return mode_single(cfg, g.get());
		if (cfg.mode == "scale") return mode_scale(cfg, g.get());
		if (cfg.mode == "replay-cmds") return mode_replay_cmds(cfg, g.get());
		if (cfg.mode == "trace-cmds") return mode_trace_cmds(cfg, g.get());
		if (cfg.mode == "record") return mode_record(cfg, g.get());
		if (cfg.mode == "dump-trg") return mode_dump_trg(cfg, g.get());
		if (cfg.mode == "snap") return mode_snap(cfg, g.get());
		if (cfg.mode == "mem") return mode_mem(cfg, g.get());
		if (cfg.mode == "micro") return mode_micro(cfg, g.get());
		if (cfg.mode == "dump-regions") return mode_dump_regions(cfg, g.get());
		fprintf(stderr, "unknown mode %s\n", cfg.mode.c_str()); return 1;
	} catch (std::exception& e) { fprintf(stderr, "error: %s\n", e.what()); return 2; }
}
