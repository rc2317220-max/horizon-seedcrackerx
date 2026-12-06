// SeedCrackerX's side of the game: the world as the finders read it (the chunks the game holds), the seed the server sent, the
// chat the cracker writes to, the /seedcracker commands, and the outlines of what was found. The cracker, the finders and the
// config are the pure modules; this one is the only one that touches the game, and what it reads of the game is read on the
// game's thread (once a tick) and handed to the other threads as values.
use super::scx_config::{Config, RenderType};
use super::scx_cracker_data::{BiomeSourceFactory, DataAddedEvent, HashedSeedData, Host};
use super::scx_cracker_storage::DataStorage;
use super::scx_cracker_time_machine::Phase;
use super::scx_structure_save;
use super::scx_dimension::Dimension;
use super::scx_features::Features;
use super::scx_finder::{FinderContext, FinderQueue, SearchPositions};
use super::scx_finders::BUILDERS;
use super::scx_lang;
use super::scx_level::{ChunkPos, Level};
use super::scx_seeds::world_seed;
use super::scx_version::MCVersion;
use super::Game;
use horizon_client::chunk::Chunk;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

pub const ID: &str = "seedcrackerx";
pub const VERSION: &str = "0.2.3-local.1";
const CONFIG_FILE: &str = "seedcracker.json";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A name that lives as long as the game: block and biome names are few, and every finder compares them.
fn intern(s: &str) -> &'static str {
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut names = lock(&NAMES);
    let set = names.get_or_insert_with(HashSet::new);
    if let Some(found) = set.get(s) {
        return found;
    }
    let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
    set.insert(leaked);
    leaked
}

fn bare(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

// Local-only host: no chat, network requests or rendering.
struct GameHost {
    config: Arc<Mutex<Config>>,
    language: Mutex<String>,
    found: Mutex<Vec<i64>>,
}
impl Host for GameHost {
    fn debug(&self, _: &str) {}
    fn warn(&self, _: &str, _: &[String]) {}
    fn error(&self, _: &str) {}
    fn print_seed(&self, _: &str, _: i64) {}
    fn translate(&self, key: &str) -> String { scx_lang::translate(&lock(&self.language), key) }
    fn version(&self) -> MCVersion { lock(&self.config).get_version() }
    fn debug_enabled(&self) -> bool { false }
    fn world_seed_found(&self, seed: i64) { lock(&self.found).push(seed); }
    fn biome_source_factory(&self) -> Option<BiomeSourceFactory> { None }
}

// The world as the finders read it.

/// What each block state is: its block's name and its properties, looked up by the state's number.
struct StateTable {
    names: Vec<&'static str>,
    properties: Vec<Box<[(&'static str, &'static str)]>>,
}

impl StateTable {
    fn build(game: &Game<'_>) -> StateTable {
        let registry = game.pack.assets.registry;
        let mut names = Vec::with_capacity(registry.len());
        let mut properties = Vec::with_capacity(registry.len());
        for id in 0..registry.len() {
            match registry.state(horizon_world::registry::BlockStateId(id as u32)) {
                Some(state) => {
                    names.push(intern(bare(&state.name)));
                    properties.push(state.properties.iter().map(|(k, v)| (intern(k), intern(v))).collect::<Vec<_>>().into_boxed_slice());
                }
                None => {
                    names.push("air");
                    properties.push(Box::default());
                }
            }
        }
        StateTable { names, properties }
    }
}

/// The chunks of the level, kept for the finders' threads: the game's own handles, refreshed every few ticks.
#[derive(Default)]
struct ChunkStore {
    chunks: RwLock<HashMap<(i32, i32), Arc<Chunk>>>,
}

struct GameLevel {
    store: Arc<ChunkStore>,
    table: Arc<StateTable>,
    biome_names: Arc<Vec<&'static str>>,
    dimension: Dimension,
    air: u32,
}

impl GameLevel {
    fn chunk(&self, x: i32, z: i32) -> Option<Arc<Chunk>> {
        self.store.chunks.read().unwrap_or_else(|e| e.into_inner()).get(&(x >> 4, z >> 4)).cloned()
    }

    fn state(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        self.chunk(x, z).map(|c| c.block(x, y, z).0 as usize)
    }
}

impl Level for GameLevel {
    fn dimension(&self) -> Dimension {
        self.dimension
    }

    fn block(&self, x: i32, y: i32, z: i32) -> &'static str {
        self.state(x, y, z).and_then(|s| self.table.names.get(s).copied()).unwrap_or("air")
    }

    fn property(&self, x: i32, y: i32, z: i32, name: &str) -> Option<&'static str> {
        let s = self.state(x, y, z)?;
        self.table.properties.get(s)?.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
    }

    fn has_block_entity(&self, x: i32, y: i32, z: i32, kind: &str) -> bool {
        // Every chest and spawner the game holds has its block entity.
        self.block(x, y, z) == kind
    }

    fn block_in_tag(&self, x: i32, y: i32, z: i32, tag: &str) -> bool {
        let block = self.block(x, y, z);
        match tag {
            "logs" => block.ends_with("_log") || block.ends_with("_wood") || block.ends_with("_stem") || block.ends_with("_hyphae"),
            // BlockTags.MINEABLE_WITH_AXE: what an axe breaks fastest; the wooden blocks of a wreck are the ones asked about.
            "mineable_with_axe" => block.ends_with("_planks") || block.ends_with("_log") || block.ends_with("_wood") || block.ends_with("_stairs") && !block.contains("stone") && !block.contains("brick") && !block.contains("cobble") || block.ends_with("_fence") || block.ends_with("_slab") && block.contains("wood") || block.ends_with("_door") || block.ends_with("_trapdoor") || block == "chest" || block == "barrel" || block == "bookshelf" || block == "crafting_table",
            _ => false,
        }
    }

    fn noise_biome(&self, qx: i32, y: i32, qz: i32) -> &'static str {
        let (x, z) = (qx << 2, qz << 2);
        match self.chunk(x, z) {
            Some(c) => self.biome_names.get(c.biome(x, y, z) as usize).copied().unwrap_or("the_void"),
            None => "the_void",
        }
    }

    fn biome(&self, x: i32, y: i32, z: i32) -> &'static str {
        self.noise_biome(x >> 2, y, z >> 2)
    }

    fn world_surface_height(&self, x: i32, z: i32) -> i32 {
        match self.chunk(x, z) {
            Some(c) => c.world_surface(x & 15, z & 15, |v| v == self.air),
            None => 0,
        }
    }

    fn is_chunk_loaded(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.store.chunks.read().unwrap_or_else(|e| e.into_inner()).contains_key(&(chunk_x, chunk_z))
    }
}

// The state of the mod.

/// What `SeedCracker.INSTANCE` holds, built when the game first asks.
struct State {
    config: Arc<Mutex<Config>>,
    host: Arc<GameHost>,
    storage: Arc<DataStorage>,
    features: Arc<Features>,
    queue: FinderQueue,
    search: Option<Arc<SearchPositions>>,
    table: Arc<StateTable>,
    store: Arc<ChunkStore>,
    level: Option<Arc<GameLevel>>,
    /// The chunks the finders have been given, and the revision of the game's chunks they were read at.
    seen: HashMap<(i32, i32), u64>,
    revision: u64,
    last_refresh: u64,
    /// What the session was when last looked at: the dimension and the hash of the seed.
    session: Option<(String, i64, String)>,
    session_name: Option<String>,
    result: Option<(i64, std::path::PathBuf)>,
    export_error: Option<String>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// `getRemoteAddress().toString()`, as near as the game knows it.
fn address(game: &Game<'_>) -> String {
    game.server_address().unwrap_or("local").to_owned()
}

/// `StructureSave.getWorldName`: the file of the server, or of the world played alone.
fn session_file_name(address: &str, hashed: i64) -> String {
    let safe: String = address.chars().take(100).map(|c| {
        if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }
    }).collect();
    format!("seed-{}-{:016x}.txt", safe, hashed as u64)
}

fn structures_dir(game: &Game<'_>) -> std::path::PathBuf {
    game.native_data_dir(ID).join("SeedCracker saved structures")
}

/// `StructureSave.saveStructures`.
fn save_structures(game: &Game<'_>, name: &str, data: &[super::scx_feature::FeatureData]) {
    let dir = structures_dir(game);
    let _ = std::fs::create_dir_all(&dir);
    let encoded = scx_structure_save::to_text(data);
    if !encoded.is_empty() { let _ = std::fs::write(dir.join(name), encoded); }
}

/// `StructureSave.loadStructures`.
fn load_structures(game: &Game<'_>, name: &str, features: &Features) -> Vec<super::scx_feature::FeatureData> {
    match std::fs::read_to_string(structures_dir(game).join(name)) {
        Ok(text) => scx_structure_save::from_text(&text, &features.structure_types),
        Err(_) => Vec::new(),
    }
}

fn export_dirs(game: &Game<'_>) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "android")]
    dirs.push(std::path::PathBuf::from("/storage/emulated/0/StarlingPreview/SeedCracker"));
    dirs.push(game.native_data_dir(ID).join("seeds"));
    dirs
}
fn cached_seed(game: &Game<'_>, name: &str, hashed: i64) -> Option<(i64, std::path::PathBuf)> {
    for dir in export_dirs(game) {
        let path = dir.join(name);
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(seed) = text.trim().parse::<i64>() {
                if world_seed::to_hash(seed) == hashed { return Some((seed, path)); }
            }
        }
    }
    None
}
fn export_seed(game: &Game<'_>, name: &str, seed: i64, hashed: i64) -> std::io::Result<std::path::PathBuf> {
    if world_seed::to_hash(seed) != hashed {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Seed does not match world hash"));
    }
    let mut last = std::io::Error::other("No writable export directory");
    for dir in export_dirs(game) {
        let path = dir.join(name);
        let temp = path.with_extension("tmp");
        let write = (|| {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&temp, format!("{seed}\n"))?;
            std::fs::rename(&temp, &path)
        })();
        match write { Ok(()) => return Ok(path), Err(err) => { last = err; let _ = std::fs::remove_file(&temp); } }
    }
    Err(last)
}

fn config_path(game: &Game<'_>) -> std::path::PathBuf {
    game.native_data_dir(ID).join(CONFIG_FILE)
}

fn save_config(game: &Game<'_>, config: &Config) {
    let dir = game.native_data_dir(ID);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(CONFIG_FILE), config.to_json());
}

impl State {
    fn new(game: &Game<'_>) -> State {
        let mut config = std::fs::read_to_string(config_path(game)).ok().and_then(|t| Config::from_json(&t)).unwrap_or_default();
        config.render = RenderType::Off;
        config.database_submits = false;
        config.anonymus_submits = false;
        config.anti_xray_bypass = false;
        config.debug = false;
        let version = config.get_version();
        let host_config = Arc::new(Mutex::new(config));
        let host = Arc::new(GameHost { config: host_config.clone(), language: Mutex::new("en_us".to_owned()), found: Mutex::new(Vec::new()) });
        let features = Features::init(version, &lock(&host_config), &|_| {});
        let storage = DataStorage::new(host.clone());
        State {
            config: host_config,
            host,
            storage,
            features: Arc::new(features),
            queue: FinderQueue::new(),
            search: None,
            table: Arc::new(StateTable::build(game)),
            store: Arc::new(ChunkStore::default()),
            level: None,
            seen: HashMap::new(),
            revision: u64::MAX,
            last_refresh: 0,
            session: None,
            session_name: None,
            result: None,
            export_error: None,
        }
    }

    fn finder_context(&self) -> Option<Arc<FinderContext>> {
        let search = self.search.clone()?;
        let anti_xray_bypass = lock(&self.config).anti_xray_bypass;
        Some(Arc::new(FinderContext { features: self.features.clone(), search, storage: self.storage.clone(), anti_xray_bypass }))
    }

    /// `SeedCracker.reset`: forget what was found.
    fn reset(&mut self) {
        self.storage.clear();
        self.host = Arc::new(GameHost { config: self.config.clone(), language: Mutex::new("en_us".to_owned()), found: Mutex::new(Vec::new()) });
        self.storage = DataStorage::new(self.host.clone());
        self.queue = FinderQueue::new();
        self.store = Arc::new(ChunkStore::default());
        self.seen.clear();
        self.revision = u64::MAX;
        self.search = None;
        self.level = None;
        self.result = None;
        self.export_error = None;
    }

    /// `ReloadFinders.reloadHeight`, the hash of the seed, and the level the chunks are of.
    fn new_dimension(&mut self, game: &Game<'_>, dimension: &str, hashed_seed: i64, dimension_change: bool) {
        let (min_y, logical_height) = match dimension {
            "minecraft:the_nether" => (0, 128),
            "minecraft:the_end" => (0, 256),
            _ => (-64, 384),
        };
        self.search = Some(Arc::new(SearchPositions::reload_height(min_y, min_y + logical_height)));
        self.store = Arc::new(ChunkStore::default());
        self.seen.clear();
        self.revision = u64::MAX;
        let kind = match dimension {
            "minecraft:the_nether" => Dimension::Nether,
            "minecraft:the_end" => Dimension::End,
            _ => Dimension::Overworld,
        };
        let biome_table = match &game.world_biomes {
            Some(b) => b,
            None => game.res.biomes(),
        };
        let names: Vec<&'static str> = biome_table.list.iter().map(|b| intern(bare(&b.name))).collect();
        self.level = Some(Arc::new(GameLevel { store: self.store.clone(), table: self.table.clone(), biome_names: Arc::new(names), dimension: kind, air: game.world.air.0 }));
        let poke: DataAddedEvent = Arc::new(|s: &DataStorage| s.get_time_machine().poke(s, Some(Phase::Biomes)));
        let (active, debug) = {
            let c = lock(&self.config);
            (c.active, c.debug)
        };
        if self.storage.add_hashed_seed_data(HashedSeedData::new(hashed_seed), poke) && active && dimension_change {
            self.host.error("fetchedHashedSeed");
            if debug {
                self.host.debug(&format!("Hashed seed [{hashed_seed}]"));
            }
        }
    }

    /// Looks at the game: a new dimension or seed, and the chunks that arrived.
    fn poll(&mut self, game: &Game<'_>) {
        *lock(&self.host.language) = game.settings.language.clone();
        let Some(player) = game.native_player() else {
            if self.session.take().is_some() {
                if let Some(name) = self.session_name.take() { save_structures(game, &name, &self.storage.base_data()); }
                self.reset();
            }
            return;
        };
        let hashed = match game.remote.as_ref() {
            Some(r) => r.hashed_seed,
            None => world_seed::to_hash(game.level.seed),
        };
        let key = (player.dimension.to_string(), hashed, address(game));
        if self.session.as_ref() != Some(&key) {
            let same_world = self.session.as_ref().is_some_and(|(_, h, a)| *h == key.1 && *a == key.2);
            if !same_world {
                if let Some(name) = self.session_name.take() { save_structures(game, &name, &self.storage.base_data()); }
                self.reset();
                let name = session_file_name(&key.2, hashed);
                self.result = cached_seed(game, &name, hashed);
                self.session_name = Some(name.clone());
                if self.result.is_none() {
                    for data in load_structures(game, &name, &self.features) {
                        let event: DataAddedEvent = Arc::new(|s: &DataStorage| s.get_time_machine().poke(s, Some(Phase::Lifting)));
                        self.storage.add_base_data(data, event);
                    }
                }
            }
            self.new_dimension(game, &key.0, hashed, same_world);
            self.session = Some(key);
        }
        if self.result.is_none() { self.sync_chunks(game); }
    }

    fn take_found(&mut self, game: &Game<'_>) {
        let found = std::mem::take(&mut *lock(&self.host.found));
        let (Some((_, hashed, _)), Some(name)) = (self.session.as_ref(), self.session_name.as_ref()) else { return };
        if self.result.is_some() { return; }
        for seed in found {
            if world_seed::to_hash(seed) != *hashed { continue; }
            match export_seed(game, name, seed, *hashed) {
                Ok(path) => { self.result = Some((seed, path)); self.export_error = None; break; }
                Err(err) => { self.export_error = Some(err.to_string()); }
            }
        }
    }

    fn sync_chunks(&mut self, game: &Game<'_>) {
        let revision = game.world.chunks.membership_revision();
        let refresh_due = game.ticks.saturating_sub(self.last_refresh) >= 20;
        if revision == self.revision && !refresh_due {
            return;
        }
        self.last_refresh = game.ticks;
        let mut arrived: Vec<(i32, i32)> = Vec::new();
        {
            let mut store = self.store.chunks.write().unwrap_or_else(|e| e.into_inner());
            if revision != self.revision {
                let present: HashSet<(i32, i32)> = game.world.chunks.keys().copied().collect();
                store.retain(|k, _| present.contains(k));
                self.seen.retain(|k, _| present.contains(k));
                for k in &present {
                    if !self.seen.contains_key(k) {
                        self.seen.insert(*k, game.ticks);
                        arrived.push(*k);
                    }
                }
            }
            for (k, c) in &game.world.chunks {
                match store.get(k) {
                    Some(old) if Arc::ptr_eq(old, c) => {}
                    old => {
                        // A server sends a chunk whole. The game's own world finishes a chunk after it shows (the structures come
                        // with the decoration), so a chunk that changes soon after it arrived is given to the finders again.
                        if old.is_some() && !arrived.contains(k) && game.ticks.saturating_sub(self.seen.get(k).copied().unwrap_or(0)) <= 600 {
                            arrived.push(*k);
                        }
                        store.insert(*k, c.clone());
                    }
                }
            }
        }
        self.revision = revision;
        if arrived.is_empty() {
            return;
        }
        arrived.sort_unstable();
        self.run_finders(&arrived);
    }

    fn run_finders(&self, chunks: &[(i32, i32)]) {
        let (Some(ctx), Some(level)) = (self.finder_context(), self.level.clone()) else { return };
        let config = lock(&self.config);
        for (x, z) in chunks {
            self.queue.on_chunk_data(ctx.clone(), &config, level.clone() as Arc<dyn Level>, ChunkPos::new(*x, *z), &BUILDERS);
        }
    }

}

fn with<R>(game: &mut Game<'_>, f: impl FnOnce(&mut State, &mut Game<'_>) -> R) -> R {
    let mut state = STATE.with(|s| s.borrow_mut().take()).unwrap_or_else(|| State::new(game));
    let out = f(&mut state, game);
    STATE.with(|s| *s.borrow_mut() = Some(state));
    out
}

pub fn tick(game: &mut Game<'_>) {
    with(game, |s, game| {
        if !lock(&s.config).active { return; }
        s.poll(game);
        s.take_found(game);
        if s.session.is_some() && s.result.is_none() && s.export_error.is_none() { let _ = s.storage.tick(); }
    });
}

pub fn page_labels(game: &mut Game<'_>) -> Vec<String> {
    with(game, |s, _| {
        let active = lock(&s.config).active;
        let status = if let Some((seed, _)) = &s.result { format!("Seed: {seed}") }
            else if let Some(err) = &s.export_error { format!("Erro ao salvar: {err}") }
            else if !active { "Pausado".to_owned() }
            else if s.session.is_none() { "Aguardando mundo".to_owned() }
            else { format!("Coleta: {:.1}/{:.1} bits", s.storage.get_base_bits(), s.storage.get_wanted_bits()) };
        let path = s.result.as_ref().map(|(_, p)| p.display().to_string()).unwrap_or_else(|| "TXT automatico apos validar".to_owned());
        vec![format!("Busca: {}", if active { "ATIVA" } else { "PAUSADA" }), status, path, "Reiniciar coleta".to_owned()]
    })
}

pub fn page_click(game: &mut Game<'_>, button: usize) {
    with(game, |s, game| {
        if button == 0 {
            { let mut c = lock(&s.config); c.active = !c.active; }
            if let Some(name) = s.session_name.take() { save_structures(game, &name, &s.storage.base_data()); }
            s.session = None;
            s.reset();
            save_config(game, &lock(&s.config));
        } else if button == 3 {
            s.session = None;
            s.session_name = None;
            s.reset();
        }
    });
}

/// Its row in Options > Mods.
pub fn listed() -> (String, String, String) {
    (ID.to_owned(), format!("SeedCracker Local {VERSION}"), DESCRIPTION.to_owned())
}

pub const DESCRIPTION: &str = "Recupera e valida seeds usando dados locais. Exporta TXT sem rede externa ou contornos.";
