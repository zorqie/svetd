use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::engine::patch::PatchStore;
use crate::input::parser::ParserState;
use crate::settings::{StoreSettings, TimeUnit};
use crate::store::binding_store::BindingStore;
use crate::store::cue_list_store::CueListStore;
use crate::store::cue_store::CueStore;
use crate::store::effect_store::EffectStore;
use crate::store::executor_store::ExecutorStore;
use crate::store::group_store::GroupStore;
use crate::store::layout_store::LayoutStore;
use crate::store::playback_store::PlaybackStore;
use crate::store::preset_store::PresetStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoreKind {
    Patch,
    Effects,
    Cues,
    CueLists,
    Presets,
    Groups,
    Layouts,
    Playbacks,
    Executors,
    Bindings,
}

impl StoreKind {
    #[allow(dead_code)] // kept for uniform enumeration of all 10 stores
    pub const ALL: [StoreKind; 10] = [
        StoreKind::Patch,
        StoreKind::Effects,
        StoreKind::Cues,
        StoreKind::CueLists,
        StoreKind::Presets,
        StoreKind::Groups,
        StoreKind::Layouts,
        StoreKind::Playbacks,
        StoreKind::Executors,
        StoreKind::Bindings,
    ];

    pub fn filename(self) -> &'static str {
        match self {
            StoreKind::Patch => "patch.json",
            StoreKind::Effects => "effects.json",
            StoreKind::Cues => "cues.json",
            StoreKind::CueLists => "cuelists.json",
            StoreKind::Presets => "presets.json",
            StoreKind::Groups => "groups.json",
            StoreKind::Layouts => "layouts.json",
            StoreKind::Playbacks => "playbacks.json",
            StoreKind::Executors => "executors.json",
            StoreKind::Bindings => "bindings.json",
        }
    }

    pub fn configured_path(self, settings: &StoreSettings) -> &str {
        match self {
            StoreKind::Patch => &settings.patch,
            StoreKind::Effects => &settings.effects,
            StoreKind::Cues => &settings.cues,
            StoreKind::CueLists => &settings.cuelists,
            StoreKind::Presets => &settings.presets,
            StoreKind::Groups => &settings.groups,
            StoreKind::Layouts => &settings.layouts,
            StoreKind::Playbacks => &settings.playbacks,
            StoreKind::Executors => &settings.executors,
            StoreKind::Bindings => &settings.bindings,
        }
    }

    pub fn from_cli_name(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "patch" => Some(StoreKind::Patch),
            "effects" => Some(StoreKind::Effects),
            "cues" => Some(StoreKind::Cues),
            "cuelists" => Some(StoreKind::CueLists),
            "presets" => Some(StoreKind::Presets),
            "groups" => Some(StoreKind::Groups),
            "layouts" => Some(StoreKind::Layouts),
            "playbacks" => Some(StoreKind::Playbacks),
            "executors" => Some(StoreKind::Executors),
            "bindings" => Some(StoreKind::Bindings),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoadTarget {
    Show,
    Store(StoreKind),
}

#[derive(Debug)]
pub enum LoadedStore {
    Patch(PatchStore),
    Effects(EffectStore),
    Cues(CueStore),
    CueLists(CueListStore),
    Presets(PresetStore),
    Groups(GroupStore),
    Layouts(LayoutStore),
    Playbacks(PlaybackStore),
    Executors(ExecutorStore),
    Bindings(BindingStore),
}

#[derive(Debug)]
pub struct ShowData {
    pub patch: PatchStore,
    pub effects: EffectStore,
    pub cues: CueStore,
    pub cuelists: CueListStore,
    pub presets: PresetStore,
    pub groups: GroupStore,
    pub layouts: LayoutStore,
    pub playbacks: PlaybackStore,
    pub executors: ExecutorStore,
    pub bindings: BindingStore,
}

pub struct Show {
    pub patch: Arc<RwLock<PatchStore>>,
    pub effects: Arc<RwLock<EffectStore>>,
    pub cues: Arc<RwLock<CueStore>>,
    pub cuelists: Arc<RwLock<CueListStore>>,
    pub presets: Arc<RwLock<PresetStore>>,
    pub groups: Arc<RwLock<GroupStore>>,
    pub layouts: Arc<RwLock<LayoutStore>>,
    pub playbacks: Arc<RwLock<PlaybackStore>>,
    pub executors: Arc<RwLock<ExecutorStore>>,
    pub bindings: Arc<RwLock<BindingStore>>,
    paths: Option<StoreSettings>,
}

impl Default for Show {
    fn default() -> Self {
        Self {
            patch: Arc::new(RwLock::new(PatchStore::default())),
            effects: Arc::new(RwLock::new(EffectStore::default())),
            cues: Arc::new(RwLock::new(CueStore::new())),
            cuelists: Arc::new(RwLock::new(CueListStore::default())),
            presets: Arc::new(RwLock::new(PresetStore::new())),
            groups: Arc::new(RwLock::new(GroupStore::default())),
            layouts: Arc::new(RwLock::new(LayoutStore::default())),
            playbacks: Arc::new(RwLock::new(PlaybackStore::new())),
            executors: Arc::new(RwLock::new(ExecutorStore::new())),
            bindings: Arc::new(RwLock::new(BindingStore::new())),
            paths: None,
        }
    }
}

#[allow(dead_code)] // wired in B041/B042
fn append_ext(path: &Path, ext: &str) -> PathBuf {
    PathBuf::from(format!("{}.{}", path.display(), ext))
}

#[allow(dead_code)] // wired in B041/B042
fn is_zip_file(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("zip"))
        .unwrap_or(false)
    {
        return true;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_ok() {
        return magic == *b"PK\x03\x04" || magic == *b"PK\x05\x06";
    }
    false
}

#[allow(dead_code)] // wired in B041/B042
fn find_zip_entry_name(archive: &mut ZipArchive<File>, filename: &str) -> Option<String> {
    let mut prefixed_match: Option<String> = None;
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        if name == filename {
            return Some(entry.name().to_string());
        }
        if prefixed_match.is_none() {
            let mut parts = name.split('/');
            if let (Some(_dir), Some(base), None) = (parts.next(), parts.next(), parts.next()) {
                if base.eq_ignore_ascii_case(filename) {
                    prefixed_match = Some(entry.name().to_string());
                }
            }
        }
    }
    prefixed_match
}

#[allow(dead_code)] // wired in B041/B042
fn read_zip_entry(zip_path: &Path, filename: &str) -> Result<Option<String>, String> {
    let file = File::open(zip_path)
        .map_err(|e| format!("Failed to open zip archive '{}': {}", zip_path.display(), e))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| format!("Invalid zip archive '{}': {}", zip_path.display(), e))?;
    let Some(entry_name) = find_zip_entry_name(&mut archive, filename) else {
        return Ok(None);
    };
    let mut entry = archive.by_name(&entry_name).map_err(|e| {
        format!(
            "Failed to read '{}' from '{}': {}",
            entry_name,
            zip_path.display(),
            e
        )
    })?;
    let mut contents = String::new();
    entry.read_to_string(&mut contents).map_err(|e| {
        format!(
            "Failed to read UTF-8 content for '{}' from '{}': {}",
            entry_name,
            zip_path.display(),
            e
        )
    })?;
    Ok(Some(contents))
}

#[allow(dead_code)] // wired in B041/B042
fn parse_store_json(
    kind: StoreKind,
    contents: &str,
    parse_state: &ParserState,
) -> Result<LoadedStore, String> {
    Ok(match kind {
        StoreKind::Patch => LoadedStore::Patch(PatchStore::from_json_str(contents)?),
        StoreKind::Effects => {
            LoadedStore::Effects(EffectStore::from_json_str(contents, parse_state.default_time_unit)?)
        }
        StoreKind::Cues => LoadedStore::Cues(CueStore::from_json_str(contents, parse_state)?),
        StoreKind::CueLists => LoadedStore::CueLists(CueListStore::from_json_str(contents)?),
        StoreKind::Presets => LoadedStore::Presets(PresetStore::from_json_str(contents)?),
        StoreKind::Groups => LoadedStore::Groups(GroupStore::from_json_str(contents)?),
        StoreKind::Layouts => LoadedStore::Layouts(LayoutStore::from_json_str(contents)?),
        StoreKind::Playbacks => LoadedStore::Playbacks(PlaybackStore::from_json_str(contents)?),
        StoreKind::Executors => LoadedStore::Executors(ExecutorStore::from_json_str(contents)?),
        StoreKind::Bindings => LoadedStore::Bindings(BindingStore::from_json_str(contents)?),
    })
}

#[allow(dead_code)] // wired in B041/B042
impl LoadedStore {
    pub fn load_store(
        kind: StoreKind,
        path: Option<&Path>,
        configured: Option<&StoreSettings>,
        parse_state: &ParserState,
    ) -> Result<LoadedStore, String> {
        match path {
            None => {
                let settings = configured
                    .ok_or_else(|| "No configured store paths available".to_string())?;
                let file_path = Path::new(kind.configured_path(settings));
                let contents = fs::read_to_string(file_path).map_err(|e| {
                    format!("Failed to read '{}': {}", file_path.display(), e)
                })?;
                parse_store_json(kind, &contents, parse_state)
            }
            Some(p) => {
                if p.is_file() {
                    if is_zip_file(p) {
                        let contents = read_zip_entry(p, kind.filename())?.ok_or_else(|| {
                            format!(
                                "Archive '{}' does not contain '{}'",
                                p.display(),
                                kind.filename()
                            )
                        })?;
                        return parse_store_json(kind, &contents, parse_state);
                    }
                    let contents = fs::read_to_string(p)
                        .map_err(|e| format!("Failed to read '{}': {}", p.display(), e))?;
                    return parse_store_json(kind, &contents, parse_state);
                }

                if p.is_dir() {
                    let file_path = p.join(kind.filename());
                    let contents = fs::read_to_string(&file_path).map_err(|e| {
                        format!("Failed to read '{}': {}", file_path.display(), e)
                    })?;
                    return parse_store_json(kind, &contents, parse_state);
                }

                let json_path = append_ext(p, "json");
                if json_path.is_file() {
                    let contents = fs::read_to_string(&json_path).map_err(|e| {
                        format!("Failed to read '{}': {}", json_path.display(), e)
                    })?;
                    return parse_store_json(kind, &contents, parse_state);
                }

                let zip_path = append_ext(p, "zip");
                if zip_path.is_file() {
                    let contents = read_zip_entry(&zip_path, kind.filename())?.ok_or_else(|| {
                        format!(
                            "Archive '{}' does not contain '{}'",
                            zip_path.display(),
                            kind.filename()
                        )
                    })?;
                    return parse_store_json(kind, &contents, parse_state);
                }

                Err(format!(
                    "Could not find store '{}' at '{}'",
                    kind.filename(),
                    p.display()
                ))
            }
        }
    }
}

#[allow(dead_code)] // wired in B041/B042
impl ShowData {
    fn from_reader<F>(mut read_entry: F, default_time_unit: TimeUnit, require_any: bool) -> Result<Self, String>
    where
        F: FnMut(StoreKind) -> Result<Option<String>, String>,
    {
        let mut found_any = false;

        let patch = match read_entry(StoreKind::Patch)? {
            Some(s) => {
                found_any = true;
                PatchStore::from_json_str(&s)?
            }
            None => {
                log::warn!("Missing '{}'; using empty default", StoreKind::Patch.filename());
                PatchStore::default()
            }
        };

        // EffectStore must load before CueStore so cue parsing sees saved effects.
        let effects = match read_entry(StoreKind::Effects)? {
            Some(s) => {
                found_any = true;
                EffectStore::from_json_str(&s, default_time_unit)?
            }
            None => {
                log::warn!("Missing '{}'; using empty default", StoreKind::Effects.filename());
                EffectStore::default()
            }
        };

        let mut parse_state = ParserState::default();
        parse_state.saved_effects = effects.parsed_specs();
        parse_state.default_time_unit = default_time_unit;

        let cues = match read_entry(StoreKind::Cues)? {
            Some(s) => {
                found_any = true;
                CueStore::from_json_str(&s, &parse_state)?
            }
            None => {
                log::warn!("Missing '{}'; using empty default", StoreKind::Cues.filename());
                CueStore::new()
            }
        };

        let cuelists = match read_entry(StoreKind::CueLists)? {
            Some(s) => {
                found_any = true;
                CueListStore::from_json_str(&s)?
            }
            None => {
                log::warn!("Missing '{}'; using empty default", StoreKind::CueLists.filename());
                CueListStore::default()
            }
        };

        let presets = match read_entry(StoreKind::Presets)? {
            Some(s) => {
                found_any = true;
                PresetStore::from_json_str(&s)?
            }
            None => {
                log::warn!("Missing '{}'; using empty default", StoreKind::Presets.filename());
                PresetStore::new()
            }
        };

        let groups = match read_entry(StoreKind::Groups)? {
            Some(s) => {
                found_any = true;
                GroupStore::from_json_str(&s)?
            }
            None => {
                log::warn!("Missing '{}'; using empty default", StoreKind::Groups.filename());
                GroupStore::default()
            }
        };

        let layouts = match read_entry(StoreKind::Layouts)? {
            Some(s) => {
                found_any = true;
                LayoutStore::from_json_str(&s)?
            }
            None => {
                log::warn!("Missing '{}'; using empty default", StoreKind::Layouts.filename());
                LayoutStore::default()
            }
        };

        let playbacks = match read_entry(StoreKind::Playbacks)? {
            Some(s) => {
                found_any = true;
                PlaybackStore::from_json_str(&s)?
            }
            None => {
                log::warn!("Missing '{}'; using empty default", StoreKind::Playbacks.filename());
                PlaybackStore::new()
            }
        };

        let executors = match read_entry(StoreKind::Executors)? {
            Some(s) => {
                found_any = true;
                ExecutorStore::from_json_str(&s)?
            }
            None => {
                log::warn!("Missing '{}'; using empty default", StoreKind::Executors.filename());
                ExecutorStore::new()
            }
        };

        let bindings = match read_entry(StoreKind::Bindings)? {
            Some(s) => {
                found_any = true;
                BindingStore::from_json_str(&s)?
            }
            None => BindingStore::new(),
        };

        if require_any && !found_any {
            return Err("No recognized show store files found".to_string());
        }

        Ok(Self {
            patch,
            effects,
            cues,
            cuelists,
            presets,
            groups,
            layouts,
            playbacks,
            executors,
            bindings,
        })
    }

    pub fn load_show(
        path: Option<&Path>,
        configured: Option<&StoreSettings>,
        default_time_unit: TimeUnit,
    ) -> Result<ShowData, String> {
        match path {
            None => {
                let settings = configured
                    .ok_or_else(|| "No configured store paths available".to_string())?;
                Self::from_reader(
                    |kind| {
                        let file_path = Path::new(kind.configured_path(settings));
                        match fs::read_to_string(file_path) {
                            Ok(s) => Ok(Some(s)),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                            Err(e) => {
                                Err(format!("Failed to read '{}': {}", file_path.display(), e))
                            }
                        }
                    },
                    default_time_unit,
                    false,
                )
            }
            Some(p) => {
                if p.is_dir() {
                    return Self::from_reader(
                        |kind| {
                            let file_path = p.join(kind.filename());
                            match fs::read_to_string(&file_path) {
                                Ok(s) => Ok(Some(s)),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                                Err(e) => {
                                    Err(format!("Failed to read '{}': {}", file_path.display(), e))
                                }
                            }
                        },
                        default_time_unit,
                        true,
                    );
                }

                let zip_path = if p.is_file() {
                    p.to_path_buf()
                } else {
                    let candidate = append_ext(p, "zip");
                    if candidate.is_file() {
                        candidate
                    } else {
                        return Err(format!("Show path '{}' not found", p.display()));
                    }
                };

                // Validate archive opens before reading entries.
                let file = File::open(&zip_path).map_err(|e| {
                    format!("Failed to open zip archive '{}': {}", zip_path.display(), e)
                })?;
                let mut archive = ZipArchive::new(file).map_err(|e| {
                    format!("Invalid zip archive '{}': {}", zip_path.display(), e)
                })?;

                Self::from_reader(
                    |kind| {
                        let Some(entry_name) = find_zip_entry_name(&mut archive, kind.filename())
                        else {
                            return Ok(None);
                        };
                        let mut entry = archive.by_name(&entry_name).map_err(|e| {
                            format!(
                                "Failed to read '{}' from '{}': {}",
                                entry_name,
                                zip_path.display(),
                                e
                            )
                        })?;
                        let mut contents = String::new();
                        entry.read_to_string(&mut contents).map_err(|e| {
                            format!(
                                "Failed to read UTF-8 content for '{}' from '{}': {}",
                                entry_name,
                                zip_path.display(),
                                e
                            )
                        })?;
                        Ok(Some(contents))
                    },
                    default_time_unit,
                    true,
                )
            }
        }
    }
}

impl Show {
    pub fn load_from_settings(store: &StoreSettings, default_time_unit: TimeUnit) -> Self {
        let patch = PatchStore::load_from_file(&store.patch).unwrap_or_else(|| {
            log::warn!("Could not load {}", store.patch);
            PatchStore::default()
        });

        // EffectStore must load before CueStore so cue parsing sees saved effects.
        let effects = EffectStore::load_from_file(&store.effects, default_time_unit);
        let mut parse_state = ParserState::default();
        parse_state.saved_effects = effects.parsed_specs();
        parse_state.default_time_unit = default_time_unit;
        let cues = CueStore::load_from_file(&store.cues, &parse_state);
        let cuelists = CueListStore::load_from_file(&store.cuelists).unwrap_or_default();
        let presets = PresetStore::load_from_file(&store.presets);
        let groups = GroupStore::load_from_file(&store.groups).unwrap_or_default();
        let layouts = LayoutStore::load_from_file(&store.layouts).unwrap_or_default();
        let playbacks = PlaybackStore::load_from_file(&store.playbacks);
        let executors = ExecutorStore::load_from_file(&store.executors);
        let bindings = BindingStore::load_from_file(&store.bindings);

        Self {
            patch: Arc::new(RwLock::new(patch)),
            effects: Arc::new(RwLock::new(effects)),
            cues: Arc::new(RwLock::new(cues)),
            cuelists: Arc::new(RwLock::new(cuelists)),
            presets: Arc::new(RwLock::new(presets)),
            groups: Arc::new(RwLock::new(groups)),
            layouts: Arc::new(RwLock::new(layouts)),
            playbacks: Arc::new(RwLock::new(playbacks)),
            executors: Arc::new(RwLock::new(executors)),
            bindings: Arc::new(RwLock::new(bindings)),
            paths: Some(store.clone()),
        }
    }

    pub fn paths(&self) -> Option<&StoreSettings> {
        self.paths.as_ref()
    }

    #[allow(dead_code)] // wired in B041/B042 / future P12
    pub fn export_to_zip(&self, path: &Path) -> Result<(), String> {
        let file = File::create(path)
            .map_err(|e| format!("Failed to create zip archive '{}': {}", path.display(), e))?;
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let entries: [(&str, String); 10] = [
            (
                StoreKind::Patch.filename(),
                self.patch.read().unwrap().to_json_string()?,
            ),
            (
                StoreKind::Effects.filename(),
                self.effects.read().unwrap().to_json_string()?,
            ),
            (
                StoreKind::Cues.filename(),
                self.cues.read().unwrap().to_json_string()?,
            ),
            (
                StoreKind::CueLists.filename(),
                self.cuelists.read().unwrap().to_json_string()?,
            ),
            (
                StoreKind::Presets.filename(),
                self.presets.read().unwrap().to_json_string()?,
            ),
            (
                StoreKind::Groups.filename(),
                self.groups.read().unwrap().to_json_string()?,
            ),
            (
                StoreKind::Layouts.filename(),
                self.layouts.read().unwrap().to_json_string()?,
            ),
            (
                StoreKind::Playbacks.filename(),
                self.playbacks.read().unwrap().to_json_string()?,
            ),
            (
                StoreKind::Executors.filename(),
                self.executors.read().unwrap().to_json_string()?,
            ),
            (
                StoreKind::Bindings.filename(),
                self.bindings.read().unwrap().to_json_string()?,
            ),
        ];

        for (name, json) in entries {
            zip.start_file(name, options)
                .map_err(|e| format!("Failed to start zip entry '{}': {}", name, e))?;
            zip.write_all(json.as_bytes())
                .map_err(|e| format!("Failed to write zip entry '{}': {}", name, e))?;
        }

        zip.finish()
            .map_err(|e| format!("Failed to finalize zip archive '{}': {}", path.display(), e))?;
        Ok(())
    }

    pub fn save_cues(&self) {
        if let Some(ref paths) = self.paths {
            self.cues.read().unwrap().save_to_file(&paths.cues);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "svetd_b040_{}_{}",
            name,
            uuid::Uuid::new_v4()
        ))
    }

    fn write_zip(path: &Path, entries: &[(&str, &str)]) {
        let file = File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, body) in entries {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn test_b040_zip_roundtrip_and_single_store_extraction() {
        let settings = crate::settings::Settings::new().unwrap();
        let show = Show::load_from_settings(&settings.store, settings.default.time_unit);

        let base = temp_path("roundtrip");
        let zip_path = append_ext(&base, "zip");
        show.export_to_zip(&zip_path).unwrap();

        // Reload full show using shorthand path without `.zip`
        let loaded = ShowData::load_show(Some(&base), None, settings.default.time_unit).unwrap();

        assert_eq!(
            loaded.patch.fixtures.len(),
            show.patch.read().unwrap().fixtures.len()
        );
        assert_eq!(
            loaded.effects.effects.len(),
            show.effects.read().unwrap().effects.len()
        );
        assert_eq!(
            loaded.cues.cues.len(),
            show.cues.read().unwrap().cues.len()
        );
        assert_eq!(
            loaded.cuelists.lists.len(),
            show.cuelists.read().unwrap().lists.len()
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&loaded.presets.to_json_string().unwrap())
                .unwrap(),
            serde_json::from_str::<serde_json::Value>(
                &show.presets.read().unwrap().to_json_string().unwrap()
            )
            .unwrap()
        );
        assert_eq!(
            loaded.groups.groups.len(),
            show.groups.read().unwrap().groups.len()
        );
        // Verify bare HashMap format round-tripped for layouts
        assert_eq!(
            loaded.layouts.layouts.len(),
            show.layouts.read().unwrap().layouts.len()
        );
        assert!(loaded.layouts.get_default_layout().is_some());
        assert_eq!(
            loaded.playbacks.playbacks.len(),
            show.playbacks.read().unwrap().playbacks.len()
        );
        // Verify RawStore grid/pages round-tripped for executors
        assert_eq!(
            loaded.executors.executors.len(),
            show.executors.read().unwrap().executors.len()
        );
        assert_eq!(
            loaded.executors.pages.len(),
            show.executors.read().unwrap().pages.len()
        );

        let mut parse_state = ParserState::default();
        parse_state.saved_effects = loaded.effects.parsed_specs();
        parse_state.default_time_unit = settings.default.time_unit;

        // Extract individual stores from both `<path>.zip` and `<path>` shorthand
        for src in [zip_path.as_path(), base.as_path()] {
            assert!(matches!(
                LoadedStore::load_store(StoreKind::Cues, Some(src), None, &parse_state),
                Ok(LoadedStore::Cues(c)) if c.cues.len() == loaded.cues.cues.len()
            ));
            assert!(matches!(
                LoadedStore::load_store(StoreKind::Layouts, Some(src), None, &parse_state),
                Ok(LoadedStore::Layouts(l)) if l.layouts.len() == loaded.layouts.layouts.len()
            ));
            assert!(matches!(
                LoadedStore::load_store(StoreKind::Executors, Some(src), None, &parse_state),
                Ok(LoadedStore::Executors(e)) if e.executors.len() == loaded.executors.executors.len()
            ));
            assert!(matches!(
                LoadedStore::load_store(StoreKind::Presets, Some(src), None, &parse_state),
                Ok(LoadedStore::Presets(_))
            ));
            assert!(matches!(
                LoadedStore::load_store(StoreKind::Bindings, Some(src), None, &parse_state),
                Ok(LoadedStore::Bindings(b)) if b.levels.len() == loaded.bindings.levels.len()
                    && b.buttons.len() == loaded.bindings.buttons.len()
            ));
        }

        let _ = fs::remove_file(&zip_path);
    }

    #[test]
    fn test_b040_dir_json_shorthand_and_error_handling() {
        let parse_state = ParserState::default();

        // Full show from directory `config/show`
        let dir_show = ShowData::load_show(Some(Path::new("config/show")), None, TimeUnit::Seconds)
            .expect("config/show dir should load as a show");
        assert!(!dir_show.cues.cues.is_empty());
        assert!(!dir_show.layouts.layouts.is_empty());

        // Single store via `.json` shorthand
        let cues = LoadedStore::load_store(
            StoreKind::Cues,
            Some(Path::new("config/show/cues")),
            None,
            &parse_state,
        )
        .expect("config/show/cues should resolve to config/show/cues.json");
        assert!(matches!(cues, LoadedStore::Cues(c) if !c.cues.is_empty()));

        // Malformed JSON file -> Err
        let bad_json = temp_path("bad_cues.json");
        fs::write(&bad_json, "{ not valid json").unwrap();
        assert!(LoadedStore::load_store(StoreKind::Cues, Some(&bad_json), None, &parse_state).is_err());
        let _ = fs::remove_file(&bad_json);

        // Malformed JSON inside zip -> Err (both single-store and full-show)
        let bad_zip = temp_path("bad_show.zip");
        write_zip(&bad_zip, &[("cues.json", "{ nope")]);
        assert!(LoadedStore::load_store(StoreKind::Cues, Some(&bad_zip), None, &parse_state).is_err());
        assert!(ShowData::load_show(Some(&bad_zip), None, TimeUnit::Seconds).is_err());
        let _ = fs::remove_file(&bad_zip);

        // Missing entry in valid zip -> Err
        let partial_zip = temp_path("partial.zip");
        write_zip(&partial_zip, &[("groups.json", r#"{"groups":{}}"#)]);
        assert!(LoadedStore::load_store(StoreKind::Cues, Some(&partial_zip), None, &parse_state).is_err());
        let _ = fs::remove_file(&partial_zip);

        // Empty zip -> Err
        let empty_zip = temp_path("empty.zip");
        write_zip(&empty_zip, &[]);
        assert!(ShowData::load_show(Some(&empty_zip), None, TimeUnit::Seconds).is_err());
        let _ = fs::remove_file(&empty_zip);

        // Nonexistent path -> Err
        let missing = temp_path("does_not_exist");
        assert!(ShowData::load_show(Some(&missing), None, TimeUnit::Seconds).is_err());
        assert!(LoadedStore::load_store(StoreKind::Cues, Some(&missing), None, &parse_state).is_err());
    }
}
