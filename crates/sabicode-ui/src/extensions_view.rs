//! Extensions viewlet + Extension details editor (Phase 5), ported from
//! `reference/vscode/src/vs/workbench/contrib/extensions/browser/{extensionsViewlet,extensionsList,extensionEditor}.ts`
//! and `media/{extension,extensionEditor}.css` (72px list rows with 42px icons; 128px icon + 26px title header).
//!
//! All network / disk work runs on the background executor; results are applied on the UI thread.
//! Installed extensions are activated natively right away: color themes, grammars & languages,
//! snippets, keybindings and setting defaults (no extension host needed for declarative contributions).

use crate::palette::{tc, tca, tk};
use super::*;
use sabicode_marketplace::{
    ExtensionsStore, GalleryClient, GalleryExtension, InstalledExtension, ReadmeBlock, SnippetRegistry, SortBy,
    configuration_defaults, configured_galleries, default_extensions_dir, install_from_gallery, keybinding_rules,
    parse_readme,
};

/// What the details editor shows.
#[derive(Clone)]
pub struct ExtensionDetails {
    pub id: String,
    pub gallery: Option<GalleryExtension>,
    pub readme: Option<Vec<ReadmeBlock>>,
    pub readme_error: Option<String>,
}

#[derive(Default)]
pub struct ExtensionsState {
    pub query: String,
    pub results: Vec<GalleryExtension>,
    pub popular: Vec<GalleryExtension>,
    pub installed: Vec<InstalledExtension>,
    pub searching: bool,
    pub popular_requested: bool,
    pub errors: Vec<String>,
    pub search_generation: u64,
    pub search_requested: bool,
    /// `id -> "Installing" | "Uninstalling"`.
    pub busy: HashMap<String, &'static str>,
    pub details: Option<ExtensionDetails>,
    /// The details editor is the active editor (replaces the text editor group).
    pub details_active: bool,
    /// Icon URL -> cached file (`~/.sabicode/cache/extension-icons`).
    pub icons: HashMap<String, PathBuf>,
    pub icon_requested: HashSet<String>,
    pub store: Option<ExtensionsStore>,
    pub snippets: SnippetRegistry,
    /// Built-in + enabled user extension folders (themes, grammars, snippets come from these).
    pub roots: Vec<PathBuf>,
}

/// `1.2M`, `345K`, `999` like VS Code's install count widget.
fn format_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0).replace(".0M", "M")
    } else if n >= 1_000 {
        format!("{}K", n / 1_000)
    } else {
        n.to_string()
    }
}

fn unix_now() -> std::time::Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// UTC `(year, month, day, hour, minute, second)` (Howard Hinnant's `civil_from_days`).
fn civil_now() -> (i64, u32, u32, u32, u32, u32) {
    let secs = unix_now().as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, (rem / 3600) as u32, (rem % 3600 / 60) as u32, (rem % 60) as u32)
}

fn icon_cache_dir() -> Option<PathBuf> {
    default_extensions_dir().and_then(|d| d.parent().map(|p| p.join("cache").join("extension-icons")))
}

/// Picks a file extension from the image bytes (Marketplace icon URLs have none).
fn image_ext(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "jpg"
    } else if bytes.starts_with(b"GIF8") {
        "gif"
    } else if bytes.starts_with(b"RIFF") {
        "webp"
    } else {
        "svg"
    }
}

fn url_key(url: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    format!("{:016x}", h.finish())
}

impl SabiWorkbench {
    fn gallery_client(&self) -> Option<GalleryClient> {
        let microsoft = self.config.get_bool("extensions.gallery.microsoft").unwrap_or(true);
        GalleryClient::new(configured_galleries(microsoft)).ok()
    }

    /// Re-applies every declarative contribution of the built-in + enabled user extensions:
    /// grammars/languages (re-attached to open editors), color theme, snippets, keybindings, setting defaults.
    pub fn reload_extension_contributions(&mut self) {
        if self.ext.store.is_none() {
            self.ext.store = default_extensions_dir().map(ExtensionsStore::new);
        }
        self.ext.installed = self.ext.store.as_ref().map(ExtensionsStore::list).unwrap_or_default();
        let user_roots: Vec<PathBuf> = self
            .ext
            .installed
            .iter()
            .filter(|e| e.enabled)
            .map(|e| e.location.clone())
            .collect();
        let mut roots: Vec<PathBuf> = sabicode_theme::builtin_extension_roots();
        roots.extend(user_roots.iter().cloned());
        self.ext.roots = roots;

        crate::perf::phase("ext_roots");
        // Grammars & languages: rebuild the registry and re-detect open editors' languages.
        // Built-ins never change at runtime: start from the startup scan instead of re-reading them.
        let mut reg = SyntaxRegistry::clone(&self.builtin_syntax);
        reg.scan_extensions(user_roots.clone(), true);
        let reg = Arc::new(reg);
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()) {
            if let Some(p) = tab.file_path.clone() {
                tab.language = reg.detect_language(&p);
            }
            tab.attach_syntax(&reg);
        }
        self.syntax_registry = reg;

        crate::perf::phase("ext_grammars");
        // Snippets (built-ins too: VS Code ships snippets for many languages).
        self.ext.snippets = SnippetRegistry::load(&self.ext.roots);

        crate::perf::phase("ext_snippets");
        // Setting defaults contributed by user extensions (before the host starts: it gets a snapshot).
        for (key, value) in configuration_defaults(&user_roots) {
            self.config.set(ConfigTarget::Default, key, value);
        }

        crate::perf::phase("ext_config");
        // Extensions with code run in the Node.js extension host; this also registers their commands.
        self.restart_extension_host();

        crate::perf::phase("ext_host");
        // Keybindings: defaults < extensions < user keybindings.json.
        self.keybindings.reset_to_defaults();
        // Only bindings to known commands: built-ins plus commands of extensions running in the host
        // (registered by `restart_extension_host`). Others would shadow a built-in shortcut and do nothing.
        let rules: Vec<_> = keybinding_rules(&user_roots)
            .into_iter()
            .filter(|r| self.commands.contains(r.command.trim_start_matches('-')))
            .collect();
        self.keybindings.add_extension_rules(rules);
        if let Some(path) = paths::user_keybindings_path()
            && let Ok(raw) = fs::read_to_string(&path)
        {
            let _ = self.keybindings.load_jsonc(&raw);
        }

        crate::perf::phase("ext_keybindings");
        // Problem matchers (`contributes.problemPatterns` / `problemMatchers`) for tasks.
        self.tasks_load_matchers();

        crate::perf::phase("ext_matchers");
        // The configured color theme may come from an extension that just got (un)installed.
        let msg = std::mem::take(&mut self.status_message);
        self.color_theme_setting.clear();
        self.apply_color_theme_setting();
        self.status_message = msg;
        // Manifests were parsed once for all readers above; don't keep them in memory.
        sabicode_core::manifest::clear();
    }

    /// All color themes from built-in + enabled user extensions.
    pub fn available_color_themes(&self) -> Vec<sabicode_theme::ColorThemeContribution> {
        sabicode_theme::list_color_themes_in(&self.ext.roots)
    }

    /// Snippet suggestions for the active editor's language (`SnippetCompletionProvider`).
    pub fn snippet_completion_items(&self) -> Vec<CompletionItem> {
        let Some(tab) = self.active_tab() else {
            return Vec::new();
        };
        let snippets = self.ext.snippets.for_language(&tab.language.id);
        if snippets.is_empty() {
            return Vec::new();
        }
        // Variable values (`snippetVariables.ts` resolvers) for the active editor.
        let rope = tab.buffer.rope();
        let cursor = tab.primary_cursor();
        let sel = cursor.selection_range();
        let selected: String = rope.slice(sel.start.min(rope.len_chars())..sel.end.min(rope.len_chars())).to_string();
        let line_idx = rope.char_to_line(cursor.head.min(rope.len_chars()));
        let line_text = rope.line(line_idx).to_string().trim_end_matches(['\r', '\n']).to_string();
        let line_ws: String = line_text.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let word = tab.prefix_at_primary_cursor().0;
        let path = tab.file_path.clone();
        let root = self.workspace_root.clone();
        let line_comment = tab.language.line_comment.clone();
        let tab_size = self.config.get_u64("editor.tabSize").unwrap_or(4) as usize;
        let indent_unit = if self.config.get_bool("editor.insertSpaces").unwrap_or(true) {
            " ".repeat(tab_size.max(1))
        } else {
            "\t".to_string()
        };
        let resolve = move |name: &str| -> Option<String> {
            let file = path.as_deref();
            let s = |o: Option<&std::ffi::OsStr>| o.map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            let (y, mo, d, h, mi, se) = civil_now();
            Some(match name {
                "SELECTION" | "TM_SELECTED_TEXT" => selected.clone(),
                "TM_CURRENT_LINE" => line_text.clone(),
                "TM_CURRENT_WORD" => word.clone(),
                "TM_LINE_INDEX" => line_idx.to_string(),
                "TM_LINE_NUMBER" => (line_idx + 1).to_string(),
                "TM_FILENAME" => s(file.and_then(Path::file_name)),
                "TM_FILENAME_BASE" => s(file.and_then(Path::file_stem)),
                "TM_DIRECTORY" => file.and_then(Path::parent).map(|p| p.display().to_string()).unwrap_or_default(),
                "TM_DIRECTORY_BASE" => s(file.and_then(Path::parent).and_then(Path::file_name)),
                "TM_FILEPATH" => file.map(|p| p.display().to_string()).unwrap_or_default(),
                "RELATIVE_FILEPATH" => file
                    .map(|p| p.strip_prefix(&root).unwrap_or(p).display().to_string())
                    .unwrap_or_default(),
                "WORKSPACE_NAME" => s(root.file_name()),
                "WORKSPACE_FOLDER" => root.display().to_string(),
                "LINE_COMMENT" => line_comment.clone(),
                "BLOCK_COMMENT_START" | "BLOCK_COMMENT_END" | "CLIPBOARD" => String::new(),
                "CURRENT_YEAR" => y.to_string(),
                "CURRENT_YEAR_SHORT" => format!("{:02}", y % 100),
                "CURRENT_MONTH" => format!("{mo:02}"),
                "CURRENT_DATE" => format!("{d:02}"),
                "CURRENT_HOUR" => format!("{h:02}"),
                "CURRENT_MINUTE" => format!("{mi:02}"),
                "CURRENT_SECOND" => format!("{se:02}"),
                "CURRENT_SECONDS_UNIX" => unix_now().as_secs().to_string(),
                "RANDOM" => format!("{:06}", unix_now().subsec_nanos() % 1_000_000),
                "RANDOM_HEX" => format!("{:06x}", unix_now().subsec_nanos() % 0x100_0000),
                _ => return None,
            })
        };
        snippets
            .iter()
            .filter(|s| !s.prefix.is_empty())
            .map(|s| {
                let body = sabicode_lsp::client::resolve_snippet_variables(&s.body, &resolve);
                let body = sabicode_lsp::client::adjust_snippet_whitespace(&body, &line_ws, &indent_unit);
                let (insert_text, caret_offset) = sabicode_lsp::client::snippet_to_text(&body);
                CompletionItem {
                    label: s.prefix.clone(),
                    kind: sabicode_lsp::SymbolKind::Snippet,
                    detail: format!("{} ({})", s.name, s.source),
                    documentation: if s.description.is_empty() { s.body.clone() } else { s.description.clone() },
                    insert_text,
                    caret_offset,
                    sort_text: Some(format!("~{}", s.prefix)),
                    ..Default::default()
                }
            })
            .collect()
    }

    // ---------------------------------------------------------------------------------------------
    // Background actions
    // ---------------------------------------------------------------------------------------------

    /// Searches all galleries (debounced while typing). An empty query shows Installed + Popular.
    pub fn ext_search(&mut self, debounce: bool, cx: &mut Context<Self>) {
        self.ext.search_generation += 1;
        let generation = self.ext.search_generation;
        let query = self.ext.query.trim().to_string();
        if query.is_empty() {
            self.ext.results.clear();
            self.ext.searching = false;
            return;
        }
        let Some(client) = self.gallery_client() else {
            self.ext.errors = vec!["Could not initialize TLS for the extension galleries.".into()];
            return;
        };
        self.ext.searching = true;
        cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                let stale = this
                    .update(cx, |wb: &mut SabiWorkbench, _| wb.ext.search_generation != generation)
                    .unwrap_or(true);
                if stale {
                    return;
                }
            }
            let res = cx
                .background_executor()
                .spawn(async move { client.search(&query, SortBy::Relevance, 50) })
                .await;
            let _ = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                if wb.ext.search_generation != generation {
                    return;
                }
                wb.ext.searching = false;
                wb.ext.errors = res.errors.iter().map(|(g, e)| format!("{g}: {e}")).collect();
                wb.ext.results = res.extensions;
                cx.notify();
            });
        })
        .detach();
    }

    /// Loads the "Popular" list once, when the Extensions view is first shown.
    pub fn ext_ensure_popular(&mut self, cx: &mut Context<Self>) {
        if self.ext.popular_requested {
            return;
        }
        self.ext.popular_requested = true;
        let Some(client) = self.gallery_client() else { return };
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { client.search("", SortBy::InstallCount, 30) })
                .await;
            let _ = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                if !res.errors.is_empty() && res.extensions.is_empty() {
                    wb.ext.errors = res.errors.iter().map(|(g, e)| format!("{g}: {e}")).collect();
                    wb.ext.popular_requested = false; // retry next time the view opens
                }
                wb.ext.popular = res.extensions;
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads and installs a gallery extension, then activates its contributions.
    pub fn ext_install(&mut self, ext: GalleryExtension, cx: &mut Context<Self>) {
        let id = ext.id();
        if self.ext.busy.contains_key(&id) {
            return;
        }
        let (Some(client), Some(store)) = (self.gallery_client(), self.ext.store.clone()) else {
            self.status_message = "Extensions folder or TLS unavailable.".into();
            return;
        };
        self.ext.busy.insert(id.clone(), "Installing");
        self.status_message = format!("Installing {}…", ext.display_name);
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { install_from_gallery(&client, &store, &ext) })
                .await;
            let _ = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                wb.ext.busy.remove(&id);
                match res {
                    Ok(installed) => {
                        wb.reload_extension_contributions();
                        let mut msg = format!("Installed {} v{}.", installed.display_name, installed.version);
                        if installed.contributes.themes > 0 {
                            msg.push_str(" Use \"Set Color Theme\" to apply it.");
                        }
                        if installed.contributes.has_code {
                            if wb.xh.host.is_none() {
                                msg.push_str(" Its code needs Node.js (not found); declarative parts are active.");
                            }
                        }
                        wb.status_message = msg;
                    }
                    Err(e) => wb.status_message = format!("Install failed: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn ext_uninstall(&mut self, id: &str) {
        let Some(store) = self.ext.store.clone() else { return };
        match store.uninstall(id) {
            Ok(()) => {
                self.reload_extension_contributions();
                self.status_message = format!("Uninstalled {id}.");
            }
            Err(e) => self.status_message = format!("Uninstall failed: {e}"),
        }
    }

    pub fn ext_set_enabled(&mut self, id: &str, enabled: bool) {
        let Some(store) = self.ext.store.clone() else { return };
        match store.set_enabled(id, enabled) {
            Ok(()) => {
                self.reload_extension_contributions();
                self.status_message = format!("{} {id}.", if enabled { "Enabled" } else { "Disabled" });
            }
            Err(e) => self.status_message = format!("Could not change {id}: {e}"),
        }
    }

    /// Writes `workbench.colorTheme` to user `settings.json` (keeping its comments) and applies it.
    pub fn set_color_theme(&mut self, theme_id: &str) {
        let Some(path) = paths::user_settings_path() else { return };
        let current = fs::read_to_string(&path).unwrap_or_default();
        let updated = sabicode_core::set_jsonc_property(&current, "workbench.colorTheme", &serde_json::json!(theme_id));
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(e) = fs::write(&path, &updated) {
            self.status_message = format!("Could not write settings.json: {e}");
            return;
        }
        // Keep an open settings.json editor in sync.
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()) {
            if tab.file_path.as_deref() == Some(path.as_path()) && !tab.buffer.is_dirty() {
                tab.buffer = sabicode_buffer::TextBuffer::from_text(&updated);
            }
        }
        let _ = self.config.load_jsonc(ConfigTarget::User, &updated);
        self.apply_color_theme_setting();
    }

    /// Opens the details editor for an extension, loading its README in the background.
    pub fn ext_open_details(&mut self, id: String, gallery: Option<GalleryExtension>, cx: &mut Context<Self>) {
        self.ext.details = Some(ExtensionDetails { id: id.clone(), gallery: gallery.clone(), readme: None, readme_error: None });
        self.ext.details_active = true;
        let local_readme = self
            .ext
            .installed
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.readme.clone());
        let client = self.gallery_client();
        let lookup_id = id.clone();
        cx.spawn(async move |this, cx| {
            let (gallery, res): (Option<GalleryExtension>, Result<String, String>) = cx
                .background_executor()
                .spawn(async move {
                    // Installed extensions opened from the "Installed" list: look up their gallery entry
                    // (stats, Update / re-Install after uninstall), like VS Code's `ExtensionsWorkbenchService`.
                    let gallery = gallery.or_else(|| client.as_ref().and_then(|c| c.get(&lookup_id)));
                    if let Some(p) = local_readme {
                        return (gallery, fs::read_to_string(p).map_err(|e| e.to_string()));
                    }
                    let readme = match (&client, gallery.as_ref().and_then(|g| g.readme_url.as_deref())) {
                        (Some(c), Some(u)) => c.fetch_text(u).map_err(|e| e.to_string()),
                        _ => Err("No README available.".into()),
                    };
                    (gallery, readme)
                })
                .await;
            let _ = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                if let Some(d) = wb.ext.details.as_mut()
                    && d.id == id
                {
                    if d.gallery.is_none() {
                        d.gallery = gallery;
                    }
                    match res {
                        Ok(md) => d.readme = Some(parse_readme(&md)),
                        Err(e) => d.readme_error = Some(e),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Returns the cached icon file for `url`, starting a background download the first time.
    fn ext_icon(&mut self, url: Option<&str>, cx: &mut Context<Self>) -> Option<PathBuf> {
        let url = url?;
        if let Some(p) = self.ext.icons.get(url) {
            return Some(p.clone());
        }
        let dir = icon_cache_dir()?;
        let key = url_key(url);
        // Already on disk from an earlier session?
        if let Ok(rd) = fs::read_dir(&dir)
            && let Some(hit) = rd.flatten().map(|e| e.path()).find(|p| p.file_stem().is_some_and(|s| s.to_string_lossy() == key))
        {
            self.ext.icons.insert(url.to_string(), hit.clone());
            return Some(hit);
        }
        if !self.ext.icon_requested.insert(url.to_string()) {
            return None;
        }
        let client = self.gallery_client()?;
        let url = url.to_string();
        cx.spawn(async move |this, cx| {
            let fetch_url = url.clone();
            let saved = cx
                .background_executor()
                .spawn(async move {
                    let bytes = client.download(&fetch_url).ok()?;
                    fs::create_dir_all(&dir).ok()?;
                    let path = dir.join(format!("{key}.{}", image_ext(&bytes)));
                    fs::write(&path, &bytes).ok()?;
                    Some(path)
                })
                .await;
            if let Some(path) = saved {
                let _ = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                    wb.ext.icons.insert(url, path);
                    cx.notify();
                });
            }
        })
        .detach();
        None
    }

    // ---------------------------------------------------------------------------------------------
    // Rendering
    // ---------------------------------------------------------------------------------------------

    fn ext_icon_element(icon: Option<PathBuf>, size_px: f32) -> gpui::AnyElement {
        match icon {
            Some(p) => gpui::img(p).w(px(size_px)).h(px(size_px)).flex_shrink_0().into_any_element(),
            None => div()
                .w(px(size_px))
                .h(px(size_px))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .text_color(tc(0x6E7681))
                .child(codicon(codicons::EXTENSIONS, size_px * 0.8))
                .into_any_element(),
        }
    }

    fn ext_button(label: &'static str, prominent: bool) -> gpui::Div {
        div()
            .h(px(18.0))
            .px(px(6.0))
            .rounded(px(2.0))
            .flex()
            .items_center()
            .text_size(px(11.0))
            .when(prominent, |d| d.bg(tk("button.background", 0x0078D4)).text_color(tk("button.foreground", 0xFFFFFF)).hover(|s| s.bg(tc(0x026EC1))))
            .when(!prominent, |d| d.bg(tc(0x313131)).text_color(tc(0xCCCCCC)).hover(|s| s.bg(tc(0x3C3C3C))))
            .cursor_pointer()
            .child(label)
    }

    /// One 72px list row (`extension.css`: `.extension-list-item`).
    #[allow(clippy::too_many_arguments)]
    fn ext_row(
        &mut self,
        id: String,
        name: String,
        publisher: String,
        description: String,
        installs: Option<u64>,
        icon: Option<PathBuf>,
        gallery: Option<GalleryExtension>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let installed = self.ext.installed.iter().find(|e| e.id == id).cloned();
        let busy = self.ext.busy.get(&id).copied();
        let selected = self.ext.details_active && self.ext.details.as_ref().is_some_and(|d| d.id == id);
        let disabled = installed.as_ref().is_some_and(|e| !e.enabled);
        let open_id = id.clone();
        let open_gallery = gallery.clone();

        let action: gpui::AnyElement = if let Some(b) = busy {
            div().text_size(px(11.0)).text_color(tc(0x9D9D9D)).child(b).into_any_element()
        } else if installed.is_some() {
            div()
                .text_color(tc(0x9D9D9D))
                .hover(|s| s.text_color(tc(0xFFFFFF)))
                .child(codicon(codicons::SETTINGS_GEAR, 14.0))
                .into_any_element()
        } else if let Some(g) = gallery.clone() {
            Self::ext_button("Install", true)
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.ext_install(g.clone(), cx);
                        cx.notify();
                    }),
                )
                .into_any_element()
        } else {
            div().into_any_element()
        };

        div()
            .h(px(72.0))
            .flex_shrink_0()
            .w_full()
            .pl(px(16.0))
            .pr(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(14.0))
            .overflow_hidden()
            .when(selected, |d| d.bg(tc(0x04395E)))
            .when(!selected, |d| d.hover(|s| s.bg(tc(0x2A2D2E))))
            .cursor_pointer()
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.ext_open_details(open_id.clone(), open_gallery.clone(), cx);
                    cx.notify();
                }),
            )
            .child(Self::ext_icon_element(icon, 42.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(disabled, |d| d.opacity(0.6))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(div().min_w(px(0.0)).overflow_hidden().text_ellipsis().font_weight(gpui::FontWeight::BOLD).text_size(px(13.0)).child(SharedString::from(name)))
                            .children(installs.filter(|n| *n > 0).map(|n| {
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(2.0))
                                    .text_size(px(11.0))
                                    .text_color(tc(0x9D9D9D))
                                    .child(codicon(codicons::CLOUD_DOWNLOAD, 12.0))
                                    .child(format_count(n))
                            })),
                    )
                    .child(div().overflow_hidden().text_ellipsis().text_size(px(13.0)).text_color(tc(0xCCCCCC)).child(SharedString::from(description)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(12.0))
                                    .text_color(tc(0x9D9D9D))
                                    .child(SharedString::from(if disabled { format!("{publisher} · Disabled") } else { publisher })),
                            )
                            .child(action),
                    ),
            )
            .into_any_element()
    }

    fn ext_section_header(title: String, count: Option<usize>) -> gpui::Div {
        div()
            .h(px(22.0))
            .flex_shrink_0()
            .px(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .text_size(px(11.0))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(tc(0xCCCCCC))
            .child(codicon(codicons::CHEVRON_DOWN, 16.0))
            .child(SharedString::from(title))
            .children(count.map(|c| {
                div()
                    .ml(px(6.0))
                    .px(px(5.0))
                    .rounded(px(2.0))
                    .bg(tc(0x616161))
                    .text_size(px(10.0))
                    .text_color(tk("badge.foreground", 0xFFFFFF))
                    .child(c.to_string())
            }))
    }

    /// Sidebar: search box, then search results, or Installed + Popular when the query is empty.
    pub fn render_extensions_viewlet(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.ext_ensure_popular(cx);
        let act_border = self.c("activityBar.activeBorder", 0x0078D4);
        let input_bg = self.c("input.background", 0x313131);
        let input_border = self.c("input.border", 0x3C3C3C);
        let focused = self.input_focus == InputFocus::ExtensionsSearch;
        let query = self.ext.query.clone();
        let galleries: Vec<String> = configured_galleries(self.config.get_bool("extensions.gallery.microsoft").unwrap_or(true))
            .into_iter()
            .map(|g| g.label)
            .collect();

        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        if query.trim().is_empty() {
            let installed = self.ext.installed.clone();
            rows.push(Self::ext_section_header("INSTALLED".into(), Some(installed.len())).into_any_element());
            if installed.is_empty() {
                rows.push(div().px(px(20.0)).py(px(6.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("No extensions installed.").into_any_element());
            }
            for e in installed {
                let gallery = self.ext.popular.iter().chain(self.ext.results.iter()).find(|g| g.id() == e.id).cloned();
                let row = self.ext_row(e.id.clone(), e.display_name.clone(), e.publisher_display_name.clone(), e.description.clone(), None, e.icon.clone(), gallery, cx);
                rows.push(row);
            }
            let popular = self.ext.popular.clone();
            rows.push(Self::ext_section_header("POPULAR".into(), None).into_any_element());
            if popular.is_empty() {
                rows.push(div().px(px(20.0)).py(px(6.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("Loading…").into_any_element());
            }
            for g in popular {
                let icon = self.ext_icon(g.icon_url.as_deref(), cx);
                let row = self.ext_row(g.id(), g.display_name.clone(), g.publisher_display_name.clone(), g.description.clone(), Some(g.install_count), icon, Some(g.clone()), cx);
                rows.push(row);
            }
        } else {
            let results = self.ext.results.clone();
            rows.push(Self::ext_section_header(format!("MARKETPLACE ({})", galleries.join(" + ")), Some(results.len())).into_any_element());
            if self.ext.searching && results.is_empty() {
                rows.push(div().px(px(20.0)).py(px(6.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("Searching…").into_any_element());
            } else if results.is_empty() {
                rows.push(div().px(px(20.0)).py(px(6.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("No extensions found.").into_any_element());
            }
            for g in results {
                let local_icon = self.ext.installed.iter().find(|e| e.id == g.id()).and_then(|e| e.icon.clone());
                let icon = local_icon.or_else(|| self.ext_icon(g.icon_url.as_deref(), cx));
                let row = self.ext_row(g.id(), g.display_name.clone(), g.publisher_display_name.clone(), g.description.clone(), Some(g.install_count), icon, Some(g.clone()), cx);
                rows.push(row);
            }
        }
        let errors = self.ext.errors.clone();

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            // Search box (`.extensions-viewlet > .header > .search-box`)
            .child(
                div()
                    .px(px(12.0))
                    .pb(px(8.0))
                    .child(
                        div()
                            .h(px(26.0))
                            .px(px(6.0))
                            .bg(input_bg)
                            .border_1()
                            .border_color(if focused { act_border } else { input_border })
                            .rounded(px(2.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(13.0))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.input_focus = InputFocus::ExtensionsSearch;
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_color(if query.is_empty() { tc(0x868686) } else { tc(0xCCCCCC) })
                                    .child(if query.is_empty() {
                                        SharedString::from("Search Extensions in Marketplace")
                                    } else {
                                        SharedString::from(format!("{query}{}", if focused { "|" } else { "" }))
                                    }),
                            )
                            .children((!query.is_empty()).then(|| {
                                div()
                                    .text_color(tc(0xCCCCCC))
                                    .hover(|s| s.text_color(tc(0xFFFFFF)))
                                    .cursor_pointer()
                                    .child(codicon(codicons::CLEAR_ALL, 14.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.ext.query.clear();
                                            this.ext_search(false, cx);
                                            cx.notify();
                                        }),
                                    )
                            })),
                    ),
            )
            .children(errors.into_iter().map(|e| {
                div()
                    .px(px(14.0))
                    .pb(px(4.0))
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .text_color(tc(0xCCA700))
                    .child(codicon(codicons::WARNING, 12.0))
                    .child(div().overflow_hidden().text_ellipsis().whitespace_nowrap().child(SharedString::from(e)))
            }))
            .child(
                div()
                    .id("extensions-list")
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element()
    }

    /// The Extension editor (`extensionEditor.css`): header with icon / name / stats / actions, then
    /// Feature Contributions and the README.
    pub fn render_extension_details(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let border_col = self.c("editorGroup.border", 0x2B2B2B);
        let Some(details) = self.ext.details.clone() else {
            return div().flex_1().into_any_element();
        };
        let installed = self.ext.installed.iter().find(|e| e.id == details.id).cloned();
        let g = details.gallery.clone();
        let name = g.as_ref().map(|g| g.display_name.clone()).or_else(|| installed.as_ref().map(|i| i.display_name.clone())).unwrap_or_else(|| details.id.clone());
        let publisher = g.as_ref().map(|g| g.publisher_display_name.clone()).or_else(|| installed.as_ref().map(|i| i.publisher_display_name.clone())).unwrap_or_default();
        let description = g.as_ref().map(|g| g.description.clone()).or_else(|| installed.as_ref().map(|i| i.description.clone())).unwrap_or_default();
        let version = installed.as_ref().map(|i| i.version.clone()).or_else(|| g.as_ref().map(|g| g.version.clone())).unwrap_or_default();
        let update = match (&installed, &g) {
            (Some(i), Some(g)) => sabicode_marketplace::compare_versions(&g.version, &i.version).is_gt(),
            _ => false,
        };
        let icon = installed.as_ref().and_then(|i| i.icon.clone()).or_else(|| {
            let url = g.as_ref().and_then(|g| g.icon_url.clone());
            self.ext_icon(url.as_deref(), cx)
        });
        let busy = self.ext.busy.get(&details.id).copied();
        let themes: Vec<sabicode_theme::ColorThemeContribution> = installed
            .as_ref()
            .filter(|i| i.enabled)
            .map(|i| self.available_color_themes().into_iter().filter(|t| t.path.starts_with(&i.location)).collect())
            .unwrap_or_default();
        let current_theme = self.color_theme_setting.clone();

        // Action buttons (`extensionActions.css`).
        let mut actions: Vec<gpui::AnyElement> = Vec::new();
        if let Some(b) = busy {
            actions.push(div().text_size(px(12.0)).text_color(tc(0x9D9D9D)).child(format!("{b}…")).into_any_element());
        } else if let Some(i) = installed.clone() {
            if update && let Some(gx) = g.clone() {
                actions.push(Self::ext_button("Update", true).on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| { this.ext_install(gx.clone(), cx); cx.notify(); })).into_any_element());
            }
            for t in themes.iter().take(3) {
                let id = t.id.clone();
                let label: &'static str = if t.id.eq_ignore_ascii_case(&current_theme) { "Active Theme" } else { "Set Color Theme" };
                let el = Self::ext_button(label, false)
                    .child(div().ml(px(4.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(t.label.clone())))
                    .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| { this.set_color_theme(&id); cx.notify(); }));
                actions.push(el.into_any_element());
            }
            let toggle_id = i.id.clone();
            let enabled = i.enabled;
            actions.push(
                Self::ext_button(if enabled { "Disable" } else { "Enable" }, false)
                    .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| { this.ext_set_enabled(&toggle_id, !enabled); cx.notify(); }))
                    .into_any_element(),
            );
            let un_id = i.id.clone();
            actions.push(
                Self::ext_button("Uninstall", false)
                    .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| { this.ext_uninstall(&un_id); cx.notify(); }))
                    .into_any_element(),
            );
        } else if let Some(gx) = g.clone() {
            let compatible = sabicode_marketplace::is_engine_compatible(&gx.engine);
            if compatible {
                actions.push(Self::ext_button("Install", true).on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| { this.ext_install(gx.clone(), cx); cx.notify(); })).into_any_element());
            } else {
                actions.push(
                    div().text_size(px(12.0)).text_color(tc(0xCCA700))
                        .child(format!("Requires VS Code {} (SabiCode is compatible with {})", gx.engine, sabicode_marketplace::PRODUCT_VERSION))
                        .into_any_element(),
                );
            }
        }

        let contributes = installed.as_ref().map(|i| i.contributes.clone());
        let needs_host = contributes.as_ref().is_some_and(|c| c.has_code);
        let stats = g.as_ref().map(|g| {
            let mut v = vec![format!("{} installs", format_count(g.install_count))];
            if g.rating_count > 0 {
                v.push(format!("★ {:.1} ({})", g.rating, g.rating_count));
            }
            v.push(g.gallery.clone());
            v.join("  |  ")
        });
        let readme = details.readme.clone();
        let readme_error = details.readme_error.clone();

        // Tab strip: open text editors stay reachable, plus the active "Extension: <name>" tab.
        let file_tabs: Vec<(usize, String)> = self.tabs.iter().enumerate().map(|(i, t)| (i, t.title.clone())).collect();

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .bg(ed_bg)
            .overflow_hidden()
            .child(
                div()
                    .h(px(vscode_layout::EDITOR_TAB_HEIGHT_PX))
                    .flex_shrink_0()
                    .w_full()
                    .bg(tc(0x181818))
                    .border_b_1()
                    .border_color(border_col)
                    .flex()
                    .flex_row()
                    .children(file_tabs.into_iter().map(|(idx, title)| {
                        div()
                            .h_full()
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .text_size(px(13.0))
                            .text_color(tc(0x9D9D9D))
                            .border_r_1()
                            .border_color(border_col)
                            .hover(|s| s.bg(tc(0x1F1F1F)).cursor_pointer())
                            .child(SharedString::from(title))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.ext.details_active = false;
                                    this.active_tab_idx = idx;
                                    this.focused_group = 0;
                                    this.input_focus = InputFocus::Editor;
                                    cx.notify();
                                }),
                            )
                    }))
                    .child(
                        div()
                            .h_full()
                            .px(px(10.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .bg(ed_bg)
                            .border_t_1()
                            .border_color(tc(0x0078D4))
                            .text_size(px(13.0))
                            .text_color(tk("button.foreground", 0xFFFFFF))
                            .child(codicon(codicons::EXTENSIONS, 14.0))
                            .child(SharedString::from(format!("Extension: {name}")))
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(4.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(codicon(codicons::CLOSE, 14.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.ext.details_active = false;
                                            this.ext.details = None;
                                            cx.notify();
                                        }),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .id("extension-details")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .px(px(20.0))
                    .py(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    // Header: 128px icon + details
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(20.0))
                            .child(Self::ext_icon_element(icon, 128.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_baseline()
                                            .gap(px(10.0))
                                            .child(div().text_size(px(26.0)).line_height(px(30.0)).font_weight(gpui::FontWeight::SEMIBOLD).child(SharedString::from(name)))
                                            .child(div().text_size(px(13.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(format!("v{version}")))),
                                    )
                                    .child(div().text_size(px(13.0)).text_color(tc(0x3794FF)).child(SharedString::from(publisher)))
                                    .children(stats.map(|s| div().text_size(px(12.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(s))))
                                    .child(div().text_size(px(13.0)).text_color(tc(0xCCCCCC)).child(SharedString::from(description)))
                                    .child(div().flex().flex_row().flex_wrap().gap(px(6.0)).pt(px(4.0)).children(actions))
                                    .children(needs_host.then(|| {
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(px(6.0))
                                            .text_size(px(12.0))
                                            .text_color(tc(0xCCA700))
                                            .child(div().flex_shrink_0().child(codicon(codicons::INFO, 14.0)))
                                            .child(div().flex_1().min_w(px(0.0)).child("This extension runs JavaScript code in the extension host (Node.js). APIs SabiCode does not implement yet are stubbed; see OUTPUT > Extension Host."))
                                    })),
                            ),
                    )
                    .children(contributes.map(|c| {
                        let labels = c.labels();
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .children(labels.into_iter().map(|l| div().px(px(6.0)).py(px(2.0)).rounded(px(2.0)).bg(tc(0x2B2B2B)).text_color(tc(0xCCCCCC)).child(SharedString::from(l))))
                    }))
                    .child(div().h(px(1.0)).w_full().bg(border_col))
                    .children(match (readme, readme_error) {
                        (Some(blocks), _) => blocks.into_iter().map(render_readme_block).collect::<Vec<_>>(),
                        (None, Some(e)) => vec![div().text_size(px(13.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(e)).into_any_element()],
                        (None, None) => vec![div().text_size(px(13.0)).text_color(tc(0x9D9D9D)).child("Loading README…").into_any_element()],
                    }),
            )
            .into_any_element()
    }
}

fn render_readme_block(b: ReadmeBlock) -> gpui::AnyElement {
    match b {
        ReadmeBlock::Heading(level, t) => {
            let size = match level {
                1 => 26.0,
                2 => 20.0,
                3 => 16.0,
                _ => 14.0,
            };
            div()
                .pt(px(if level <= 2 { 10.0 } else { 6.0 }))
                .text_size(px(size))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(tc(0xE0E0E0))
                .when(level <= 2, |d| d.pb(px(4.0)).border_b_1().border_color(tc(0x2B2B2B)))
                .child(SharedString::from(t))
                .into_any_element()
        }
        ReadmeBlock::Paragraph(t) => div().text_size(px(14.0)).line_height(px(22.0)).text_color(tc(0xCCCCCC)).child(SharedString::from(t)).into_any_element(),
        ReadmeBlock::Quote(t) => div()
            .pl(px(12.0))
            .border_l_4()
            .border_color(tc(0x3C3C3C))
            .text_size(px(14.0))
            .text_color(tc(0x9D9D9D))
            .child(SharedString::from(t))
            .into_any_element(),
        ReadmeBlock::ListItem { depth, ordered, text } => div()
            .pl(px(18.0 * depth as f32))
            .flex()
            .flex_row()
            .gap(px(6.0))
            .text_size(px(14.0))
            .line_height(px(22.0))
            .text_color(tc(0xCCCCCC))
            .child(div().flex_shrink_0().child(match ordered {
                Some(n) => format!("{n}."),
                None => "•".to_string(),
            }))
            .child(div().flex_1().min_w(px(0.0)).child(SharedString::from(text)))
            .into_any_element(),
        ReadmeBlock::Code { text, .. } => div()
            .p(px(10.0))
            .rounded(px(2.0))
            .bg(tc(0x2B2B2B))
            .font_family(MONO_FONT)
            .text_size(px(13.0))
            .text_color(tc(0xD4D4D4))
            .flex()
            .flex_col()
            .children(text.lines().map(|l| div().whitespace_nowrap().child(SharedString::from(if l.is_empty() { " ".to_string() } else { l.to_string() }))).collect::<Vec<_>>())
            .into_any_element(),
        ReadmeBlock::Rule => div().h(px(1.0)).w_full().bg(tc(0x2B2B2B)).into_any_element(),
    }
}
