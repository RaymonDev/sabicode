// Tier 2–4 API surface of the extension host: language feature providers (`extHostLanguageFeatures.ts`),
// tree views (`extHostTreeViews.ts`), terminals (`extHostTerminalService.ts`), source control
// (`extHostSCM.ts`) and webviews (`extHostWebview.ts`, `extHostWebviewPanels.ts`, `extHostWebviewView.ts`;
// rendered by the workbench in native webviews, `sabicode-webview`).
'use strict';

/** Copies properties including getters (`Object.assign` would snapshot getter values). */
const defineAll = (base, src) => Object.defineProperties(base, Object.getOwnPropertyDescriptors(src));

const types = require('./types');
const { Disposable, EventEmitter, Uri, Range, Position, SnippetString, MarkdownString } = types;

// Document selectors are normalized here and matched in Rust (`sabicode_exthost::DocumentSelector`).
function normalizeSelector(selector) {
	const list = Array.isArray(selector) ? selector : [selector];
	return list.map(s => (typeof s === 'string' ? { language: s } : {
		language: s.language, scheme: s.scheme, notebookType: s.notebookType,
		pattern: typeof s.pattern === 'string' ? s.pattern : s.pattern?.pattern,
		base: typeof s.pattern === 'object' && s.pattern ? (s.pattern.baseUri ? s.pattern.baseUri.fsPath : s.pattern.base) : undefined,
	}));
}

// ---------------------------------------------------------------------------------------------
// Serialization for the workbench
// ---------------------------------------------------------------------------------------------

const ser = r => { r = Range.of(r); return [r.start.line, r.start.character, r.end.line, r.end.character]; };
const markdown = c => {
	if (c === undefined || c === null) { return ''; }
	if (typeof c === 'string') { return c; }
	if (Array.isArray(c)) { return c.map(markdown).filter(Boolean).join('\n\n'); }
	if (c instanceof MarkdownString || typeof c.value === 'string') {
		return c.language ? '```' + c.language + '\n' + c.value + '\n```' : c.value;
	}
	return String(c);
};

function serCompletion(item) {
	const label = typeof item.label === 'string' ? item.label : item.label?.label || '';
	let insert = item.insertText === undefined ? label : item.insertText;
	let snippet = false;
	if (insert instanceof SnippetString || (insert && typeof insert === 'object' && typeof insert.value === 'string')) { insert = insert.value; snippet = true; }
	let range = null;
	if (item.range) { const r = Range.isRange(item.range) ? item.range : (item.range.replacing || item.range.inserting); if (r) { range = ser(r); } }
	return {
		label, kind: item.kind ?? 0,
		detail: item.detail || (typeof item.label === 'object' ? (item.label.description || item.label.detail || '') : ''),
		documentation: markdown(item.documentation),
		insertText: String(insert), snippet, filterText: item.filterText, sortText: item.sortText, range,
		additionalEdits: (item.additionalTextEdits || []).map(e => ({ range: ser(e.range), text: e.newText })),
		command: item.command ? { command: item.command.command, arguments: item.command.arguments } : null,
		preselect: !!item.preselect,
	};
}

function serLocations(result) {
	if (!result) { return []; }
	const list = Array.isArray(result) ? result : [result];
	return list.map(l => {
		const uri = l.targetUri || l.uri;
		const range = l.targetSelectionRange || l.targetRange || l.range;
		return uri ? { fsPath: uri.fsPath, range: range ? ser(range) : [0, 0, 0, 0] } : null;
	}).filter(Boolean);
}

// Results of the other providers go out in LSP JSON shape, so the workbench parses language-server and
// extension results with the same Rust code (`sabicode_lsp::features`).
const { pathToFileURL } = require('url');
const lspPos = p => ({ line: p.line, character: p.character });
const lspRange = r => { r = Range.of(r); return { start: lspPos(r.start), end: lspPos(r.end) }; };
const lspUri = u => pathToFileURL(u.fsPath).href;
const lspLocation = l => {
	const uri = l.targetUri || l.uri;
	const range = l.targetSelectionRange || l.targetRange || l.range;
	return uri && range ? { uri: lspUri(uri), range: lspRange(range) } : null;
};
const lspLocations = r => (!r ? [] : (Array.isArray(r) ? r : [r]).map(lspLocation).filter(Boolean));
const lspWorkspaceEdit = e => {
	if (!e || typeof e.entries !== 'function') { return null; }
	const changes = {};
	for (const [uri, edits] of e.entries()) { changes[lspUri(uri)] = edits.map(t => ({ range: lspRange(t.range), newText: t.newText })); }
	return { changes };
};
const docString = d => (d === undefined || d === null ? undefined : markdown(d));

// ---------------------------------------------------------------------------------------------
// Feature registry
// ---------------------------------------------------------------------------------------------

function install(host) {
	const rpc = host.rpc;
	host.providers = new Map(); // handle -> { kind, selectors, provider, triggers, ext }
	host.trees = new Map(); // viewId -> { provider, handles: Map, nextHandle, emitterSub, view }
	host.terminals = new Map(); // id -> terminal object
	host.sourceControls = new Map();
	host.webviews = new Map(); // handle -> { webview, onMessage, onDisposed, onViewState }
	host.webviewViewProviders = new Map(); // viewId -> { provider, ext, options }
	host.serializers = new Map(); // viewType -> { serializer, ext }
	host.customEditors = new Map(); // viewType -> { provider, ext, options }
	host.customDocuments = new Map(); // handle -> { document, provider }
	const waitFor = async get => {
		await host.whenActivated();
		for (let i = 0; i < 50 && !get(); i++) { await new Promise(r => setTimeout(r, 100)); }
		return get();
	};

	function register(kind, ext, selector, provider, triggers = [], extra = {}) {
		const handle = host.nextId();
		const selectors = normalizeSelector(selector);
		host.providers.set(handle, { kind, selectors, provider, triggers, ext: ext.id, extra });
		rpc.notify('registerProvider', { handle, kind, selectors, triggerCharacters: triggers, retriggerCharacters: extra.retrigger || [], legend: extra.legend, extension: ext.id });
		return new Disposable(() => { host.providers.delete(handle); rpc.notify('unregisterProvider', { handle }); });
	}

	/** Providers the workbench selected for this request (`handles`), in its order. */
	function providersFor(kind, p) {
		return (p.handles || []).map(h => host.providers.get(h)).filter(r => r && r.kind === kind);
	}

	function docFor(p) {
		const d = host.documents.get(Uri.file(p.fsPath).toString());
		if (!d) { throw new Error(`document not open: ${p.fsPath}`); }
		return d.document;
	}

	const token = () => new types.CancellationTokenSource().token;

	// Commands of code actions / code lenses keep their (arbitrary) arguments here; the workbench runs
	// them by id (`executeCachedCommand`), like `CommandsConverter` in `extHostCommands.ts`.
	const commandCache = new Map();
	let nextCommand = 1;
	const cacheCommand = c => {
		if (!c || !c.command) { return undefined; }
		const id = nextCommand++;
		commandCache.set(id, c);
		if (commandCache.size > 5000) { commandCache.delete(commandCache.keys().next().value); }
		return { title: c.title || '', command: c.command, arguments: { $cache: id } };
	};
	const toDiagnostic = d => {
		const r = d.range;
		const diag = new types.Diagnostic(new Range(r.start.line, r.start.character, r.end.line, r.end.character), d.message, Math.max(0, (d.severity || 1) - 1));
		diag.source = d.source; diag.code = d.code;
		return diag;
	};

	/** Calls every selected provider of `kind`, flattening array results. */
	async function collect(kind, p, call) {
		const out = [];
		for (const reg of providersFor(kind, p)) {
			try {
				const r = await call(reg.provider, reg);
				if (Array.isArray(r)) { out.push(...r); } else if (r) { out.push(r); }
			} catch (e) { console.error(`${kind} provider of ${reg.ext} failed:`, e); }
		}
		return out;
	}

	const hierarchy = new Map(); // id -> { item, provider }
	let nextItem = 1;
	const serItem = (item, provider) => {
		const id = nextItem++;
		hierarchy.set(id, { item, provider });
		if (hierarchy.size > 5000) { hierarchy.delete(hierarchy.keys().next().value); }
		return { name: item.name, detail: item.detail || '', kind: (item.kind ?? 11) + 1, uri: lspUri(item.uri), range: lspRange(item.range), selectionRange: lspRange(item.selectionRange || item.range), $cache: id };
	};
	async function hierarchyItems(kind, p, call) {
		const out = [];
		for (const reg of providersFor(kind, p)) {
			try {
				const r = await call(reg.provider);
				for (const item of Array.isArray(r) ? r : r ? [r] : []) { out.push(serItem(item, reg.provider)); }
			} catch (e) { console.error(`${kind} provider of ${reg.ext} failed:`, e); }
		}
		return out;
	}

	const sigHelp = h => ({
		activeSignature: h.activeSignature || 0, activeParameter: h.activeParameter || 0,
		signatures: (h.signatures || []).map(s => ({
			label: s.label, documentation: docString(s.documentation), activeParameter: s.activeParameter,
			parameters: (s.parameters || []).map(pi => ({ label: pi.label, documentation: docString(pi.documentation) })),
		})),
	});
	const symbol = s => (s.location
		? { name: s.name, kind: (s.kind ?? 12) + 1, detail: s.containerName || '', range: lspRange(s.location.range), selectionRange: lspRange(s.location.range) }
		: { name: s.name, detail: s.detail || '', kind: (s.kind ?? 12) + 1, range: lspRange(s.range), selectionRange: lspRange(s.selectionRange || s.range), children: (s.children || []).map(symbol) });

	// LSP-shaped result of each feature (`p.feature`) for `provideFeature` requests.
	const featureCalls = {
		async signatureHelp(p, doc, pos) {
			const ctx = { triggerKind: p.triggerKind || 1, triggerCharacter: p.triggerCharacter || undefined, isRetrigger: !!p.isRetrigger, activeSignatureHelp: undefined };
			const [h] = await collect('signatureHelp', p, pr => pr.provideSignatureHelp(doc, pos, token(), ctx));
			return h ? sigHelp(h) : null;
		},
		async codeActions(p, doc) {
			const r = p.range;
			const range = new Range(r.start.line, r.start.character, r.end.line, r.end.character);
			const ctx = { diagnostics: (p.diagnostics || []).map(toDiagnostic), triggerKind: p.triggerKind || 1, only: p.only ? new types.CodeActionKind(p.only) : undefined };
			const actions = await collect('codeActions', p, pr => pr.provideCodeActions(doc, range, ctx, token()));
			return actions.map(a => (typeof a.command === 'string'
				? { ...cacheCommand(a), title: a.title }
				: { title: a.title, kind: a.kind ? a.kind.value : '', isPreferred: !!a.isPreferred, disabled: a.disabled, edit: lspWorkspaceEdit(a.edit), command: cacheCommand(a.command) }));
		},
		async references(p, doc, pos) {
			return lspLocations(await collect('references', p, pr => pr.provideReferences(doc, pos, { includeDeclaration: true }, token())));
		},
		async typeDefinition(p, doc, pos) { return lspLocations(await collect('typeDefinition', p, pr => pr.provideTypeDefinition(doc, pos, token()))); },
		async implementation(p, doc, pos) { return lspLocations(await collect('implementation', p, pr => pr.provideImplementation(doc, pos, token()))); },
		async declaration(p, doc, pos) { return lspLocations(await collect('declaration', p, pr => pr.provideDeclaration(doc, pos, token()))); },
		async documentHighlight(p, doc, pos) {
			const [first] = providersFor('documentHighlight', p);
			if (!first) { return []; }
			const r = await first.provider.provideDocumentHighlights(doc, pos, token());
			return (r || []).map(h => ({ range: lspRange(h.range), kind: (h.kind ?? 0) + 1 }));
		},
		async documentSymbol(p, doc) { return (await collect('documentSymbol', p, pr => pr.provideDocumentSymbols(doc, token()))).map(symbol); },
		async rename(p, doc, pos) {
			const [first] = providersFor('rename', p);
			return first ? lspWorkspaceEdit(await first.provider.provideRenameEdits(doc, pos, p.newName, token())) : null;
		},
		async inlayHints(p, doc) {
			const range = new Range(0, 0, doc.lineCount, 0);
			const hints = await collect('inlayHints', p, pr => pr.provideInlayHints(doc, range, token()));
			return hints.map(h => ({
				position: lspPos(h.position), kind: h.kind, paddingLeft: !!h.paddingLeft, paddingRight: !!h.paddingRight,
				label: typeof h.label === 'string' ? h.label : (h.label || []).map(part => ({ value: part.value })),
			}));
		},
		async semanticTokens(p, doc) {
			const [first] = providersFor('semanticTokens', p);
			const r = first ? await first.provider.provideDocumentSemanticTokens(doc, token()) : null;
			return r && r.data ? { data: Array.from(r.data) } : null;
		},
		async folding(p, doc) {
			const ranges = await collect('folding', p, pr => pr.provideFoldingRanges(doc, {}, token()));
			return ranges.map(r => ({ startLine: r.start, endLine: r.end }));
		},
		async selectionRange(p, doc, pos) {
			const [r] = await collect('selectionRange', p, pr => pr.provideSelectionRanges(doc, [pos], token()));
			const chain = s => (s ? { range: lspRange(s.range), parent: chain(s.parent) } : null);
			return r ? [chain(r)] : [];
		},
		async linkedEditing(p, doc, pos) {
			const [r] = await collect('linkedEditing', p, pr => pr.provideLinkedEditingRanges(doc, pos, token()));
			return r ? { ranges: r.ranges.map(lspRange) } : null;
		},
		async inlineCompletion(p, doc, pos) {
			const ctx = { triggerKind: p.triggerKind ?? 1, selectedCompletionInfo: undefined };
			const lists = await collect('inlineCompletion', p, pr => pr.provideInlineCompletionItems(doc, pos, ctx, token()));
			return lists.flatMap(l => (l.items ? l.items : [l])).map(i => ({
				insertText: typeof i.insertText === 'string' ? i.insertText : { value: i.insertText.value },
				range: i.range ? lspRange(i.range) : undefined, command: cacheCommand(i.command),
			}));
		},
		// Call / type hierarchy items stay here; the workbench gets LSP-shaped copies with a cache id.
		async callHierarchy(p, doc, pos) { return hierarchyItems('callHierarchy', p, pr => pr.prepareCallHierarchy(doc, pos, token())); },
		async typeHierarchy(p, doc, pos) { return hierarchyItems('typeHierarchy', p, pr => pr.prepareTypeHierarchy(doc, pos, token())); },
		async codeLens(p, doc) {
			const out = [];
			for (const reg of providersFor('codeLens', p)) {
				try {
					for (let lens of (await reg.provider.provideCodeLenses(doc, token())) || []) {
						if (!lens.command && reg.provider.resolveCodeLens) { lens = (await reg.provider.resolveCodeLens(lens, token())) || lens; }
						out.push({ range: lspRange(lens.range), command: cacheCommand(lens.command) });
					}
				} catch (e) { console.error(`codeLens provider of ${reg.ext} failed:`, e); }
			}
			return out;
		},
	};

	// ---- requests from the workbench ----
	Object.assign(host.featureHandlers, {
		async provideCompletion(p) {
			await host.whenActivated();
			const doc = docFor(p);
			const pos = new Position(p.line, p.character);
			const ctx = { triggerKind: p.triggerCharacter ? 1 : 0, triggerCharacter: p.triggerCharacter || undefined };
			const out = { items: [], isIncomplete: false };
			await Promise.all(providersFor('completion', p).map(async reg => {
				try {
					const res = await reg.provider.provideCompletionItems(doc, pos, token(), ctx);
					if (!res) { return; }
					const items = Array.isArray(res) ? res : res.items || [];
					if (!Array.isArray(res) && res.isIncomplete) { out.isIncomplete = true; }
					out.items.push(...items.map(serCompletion));
				} catch (e) { console.error(`completion provider of ${reg.ext} failed:`, e); }
			}));
			return out;
		},
		async provideHover(p) {
			const doc = docFor(p);
			const pos = new Position(p.line, p.character);
			const parts = [];
			for (const reg of providersFor('hover', p)) {
				try {
					const h = await reg.provider.provideHover(doc, pos, token());
					if (h) { parts.push(markdown(h.contents)); }
				} catch (e) { console.error(`hover provider of ${reg.ext} failed:`, e); }
			}
			return { contents: parts.filter(Boolean) };
		},
		async provideDefinition(p) {
			const doc = docFor(p);
			const pos = new Position(p.line, p.character);
			const out = [];
			for (const reg of providersFor('definition', p)) {
				try { out.push(...serLocations(await reg.provider.provideDefinition(doc, pos, token()))); } catch (e) { console.error(e); }
			}
			return out;
		},
		async provideFormatting(p) {
			const doc = docFor(p);
			const options = { tabSize: p.tabSize ?? 4, insertSpaces: p.insertSpaces ?? true };
			const reg = providersFor('formatting', p)[0];
			if (!reg) { return null; }
			const edits = await reg.provider.provideDocumentFormattingEdits(doc, options, token());
			return (edits || []).map(e => ({ range: ser(e.range), text: e.newText }));
		},
		/** Signature help, code actions, references, highlights, symbols, rename, inlay hints, code lens. */
		async provideFeature(p) {
			await host.whenActivated();
			const call = featureCalls[p.feature];
			if (!call) { throw new Error(`unknown feature ${p.feature}`); }
			return call(p, docFor(p), p.line === undefined ? undefined : new Position(p.line, p.character));
		},
		/** `callIncoming` / `callOutgoing` / `typeSupertypes` / `typeSubtypes` of a cached hierarchy item. */
		async hierarchy(p) {
			const h = hierarchy.get(p.item);
			if (!h) { throw new Error('hierarchy item is no longer available'); }
			const pr = h.provider;
			const call = {
				callIncoming: () => pr.provideCallHierarchyIncomingCalls(h.item, token()),
				callOutgoing: () => pr.provideCallHierarchyOutgoingCalls(h.item, token()),
				typeSupertypes: () => pr.provideTypeHierarchySupertypes(h.item, token()),
				typeSubtypes: () => pr.provideTypeHierarchySubtypes(h.item, token()),
			}[p.direction];
			const r = (await call()) || [];
			return r.map(x => (x.from ? { from: serItem(x.from, pr) } : x.to ? { to: serItem(x.to, pr) } : serItem(x, pr)));
		},
		async executeCachedCommand(p) {
			const c = commandCache.get(p.id);
			if (!c) { throw new Error('command is no longer available'); }
			const r = await host.executeCommand(c.command, c.arguments || []);
			return r === undefined ? null : host.toWire(r);
		},
		webviewMessage(p) { const w = host.webviews.get(p.handle); if (w) { w.onMessage.fire(p.message); } },
		webviewDisposed(p) {
			const w = host.webviews.get(p.handle);
			if (w && w.onDisposed) { w.onDisposed(); }
			const doc = host.customDocuments.get(p.handle);
			if (doc) { host.customDocuments.delete(p.handle); doc.document.dispose && doc.document.dispose(); }
		},
		/** Restores a webview panel after a restart (`WebviewPanelSerializer.deserializeWebviewPanel`). */
		async deserializeWebviewPanel(p) {
			const reg = await waitFor(() => host.serializers.get(p.viewType));
			if (!reg) { return null; }
			const handle = host.nextId();
			const panel = host.makePanel(reg.ext, handle, p.viewType, p.title, 1, true, p.options || {}, true, p.state);
			await reg.serializer.deserializeWebviewPanel(panel, p.state);
			return { handle };
		},
		/** Opens `p.fsPath` in the custom editor `p.viewType`, inside the workbench-created webview `p.handle`. */
		async resolveCustomEditor(p) {
			const reg = await waitFor(() => host.customEditors.get(p.viewType));
			if (!reg) { throw new Error(`no custom editor provider for ${p.viewType}`); }
			const panel = host.makePanel(reg.ext, p.handle, p.viewType, p.title, 1, false, reg.options.webviewOptions || {}, false);
			const uri = Uri.file(p.fsPath);
			if (typeof reg.provider.resolveCustomTextEditor === 'function') {
				await reg.provider.resolveCustomTextEditor(docFor(p), panel, token());
				return { text: true };
			}
			const document = await reg.provider.openCustomDocument(uri, { backupId: undefined, untitledDocumentData: undefined }, token());
			host.customDocuments.set(p.handle, { document, provider: reg.provider });
			if (reg.provider.onDidChangeCustomDocument) {
				reg.provider.onDidChangeCustomDocument(e => { if (e.document === document) { rpc.notify('customDocumentChanged', { handle: p.handle }); } });
			}
			await reg.provider.resolveCustomEditor(document, panel, token());
			return { text: false };
		},
		async saveCustomDocument(p) {
			const d = host.customDocuments.get(p.handle);
			if (!d || !d.provider.saveCustomDocument) { return false; }
			await d.provider.saveCustomDocument(d.document, token());
			return true;
		},
		webviewViewState(p) { const w = host.webviews.get(p.handle); if (w && w.onViewState) { w.onViewState(!!p.active, !!p.visible); } },
		/** The workbench shows a `type: webview` view: run its provider's `resolveWebviewView`. */
		async resolveWebviewView(p) {
			let reg = host.webviewViewProviders.get(p.viewId);
			if (!reg) {
				await host.whenActivated();
				for (let i = 0; i < 50 && !host.webviewViewProviders.get(p.viewId); i++) { await new Promise(r => setTimeout(r, 100)); }
				reg = host.webviewViewProviders.get(p.viewId);
				if (!reg) { return null; }
			}
			const handle = host.nextId();
			const webview = createWebview(reg.ext, handle, reg.options.webviewOptions || {});
			const disposeEmitter = new EventEmitter(), visibility = new EventEmitter();
			let title = p.title, description, badge, visible = true;
			const view = {
				viewType: p.viewId, webview,
				get title() { return title; }, set title(v) { title = v; },
				get description() { return description; }, set description(v) { description = v; },
				get badge() { return badge; }, set badge(v) { badge = v; },
				get visible() { return visible; },
				onDidDispose: disposeEmitter.event, onDidChangeVisibility: visibility.event,
				show() { rpc.notify('webviewReveal', { handle, preserveFocus: true }); },
				dispose() { rpc.notify('webviewDispose', { handle }); host.webviews.delete(handle); disposeEmitter.fire(); },
			};
			const entry = host.webviews.get(handle);
			entry.onDisposed = () => { host.webviews.delete(handle); disposeEmitter.fire(); };
			entry.onViewState = (_active, v) => { if (v !== visible) { visible = v; visibility.fire(); } };
			rpc.notify('webviewCreate', { handle, kind: 'view', viewId: p.viewId, title: p.title, extension: reg.ext.id, options: webviewOptions(reg.ext, reg.options.webviewOptions || {}) });
			await reg.provider.resolveWebviewView(view, { state: undefined }, token());
			return { handle };
		},
		async getTreeChildren(p) {
			let tree = host.trees.get(p.viewId);
			if (!tree) {
				await host.whenActivated();
				for (let i = 0; i < 20 && !host.trees.get(p.viewId); i++) { await new Promise(r => setTimeout(r, 100)); }
				tree = host.trees.get(p.viewId);
				if (!tree) { return []; }
			}
			const parent = p.handle === null || p.handle === undefined ? undefined : tree.handles.get(p.handle);
			const children = (await tree.provider.getChildren(parent)) || [];
			const out = [];
			for (const el of children) {
				const item = await tree.provider.getTreeItem(el);
				const handle = tree.nextHandle++;
				tree.handles.set(handle, el);
				const label = typeof item.label === 'string' ? item.label : item.label?.label || (item.resourceUri ? require('path').basename(item.resourceUri.fsPath) : '');
				out.push({
					handle, label,
					description: typeof item.description === 'string' ? item.description : '',
					tooltip: typeof item.tooltip === 'string' ? item.tooltip : markdown(item.tooltip),
					collapsible: item.collapsibleState || 0,
					icon: item.iconPath instanceof types.ThemeIcon ? item.iconPath.id : (item.iconPath && item.iconPath.id) || (item.collapsibleState ? null : (item.resourceUri ? 'file' : null)),
					command: item.command ? { command: item.command.command, arguments: (item.command.arguments || []).map(host.toWire) } : null,
					resource: item.resourceUri ? item.resourceUri.fsPath : null,
				});
			}
			return out;
		},
	});

	// ---- API builders used by api.js ----
	host.makeLanguagesApi = (ext, base) => defineAll(base, {
		registerCompletionItemProvider: (sel, provider, ...triggers) => register('completion', ext, sel, provider, triggers),
		registerHoverProvider: (sel, provider) => register('hover', ext, sel, provider),
		registerDefinitionProvider: (sel, provider) => register('definition', ext, sel, provider),
		registerDocumentFormattingEditProvider: (sel, provider) => register('formatting', ext, sel, provider),
		registerDocumentRangeFormattingEditProvider: (sel, provider) => register('rangeFormatting', ext, sel, provider),
		registerOnTypeFormattingEditProvider: (sel, provider, first, ...more) => register('onTypeFormatting', ext, sel, provider, [first, ...more]),
		registerCodeActionsProvider: (sel, provider) => register('codeActions', ext, sel, provider),
		registerCodeLensProvider: (sel, provider) => register('codeLens', ext, sel, provider),
		registerDocumentSymbolProvider: (sel, provider) => register('documentSymbol', ext, sel, provider),
		registerWorkspaceSymbolProvider: provider => register('workspaceSymbol', ext, '*', provider),
		registerReferenceProvider: (sel, provider) => register('references', ext, sel, provider),
		registerRenameProvider: (sel, provider) => register('rename', ext, sel, provider),
		registerSignatureHelpProvider: (sel, provider, ...rest) => {
			// `(selector, provider, ...triggerCharacters)` or `(selector, provider, metadata)`.
			const meta = rest.length === 1 && rest[0] && typeof rest[0] === 'object' ? rest[0] : { triggerCharacters: rest, retriggerCharacters: [] };
			return register('signatureHelp', ext, sel, provider, meta.triggerCharacters || [], { retrigger: meta.retriggerCharacters || [] });
		},
		registerDocumentHighlightProvider: (sel, provider) => register('documentHighlight', ext, sel, provider),
		registerDocumentLinkProvider: (sel, provider) => register('documentLink', ext, sel, provider),
		registerColorProvider: (sel, provider) => register('color', ext, sel, provider),
		registerFoldingRangeProvider: (sel, provider) => register('folding', ext, sel, provider),
		registerSelectionRangeProvider: (sel, provider) => register('selectionRange', ext, sel, provider),
		registerTypeDefinitionProvider: (sel, provider) => register('typeDefinition', ext, sel, provider),
		registerImplementationProvider: (sel, provider) => register('implementation', ext, sel, provider),
		registerDeclarationProvider: (sel, provider) => register('declaration', ext, sel, provider),
		registerInlayHintsProvider: (sel, provider) => register('inlayHints', ext, sel, provider),
		registerDocumentSemanticTokensProvider: (sel, provider, legend) => register('semanticTokens', ext, sel, provider, [], { legend }),
		registerDocumentRangeSemanticTokensProvider: (sel, provider) => register('semanticTokensRange', ext, sel, provider),
		registerInlineCompletionItemProvider: (sel, provider) => register('inlineCompletion', ext, sel, provider),
		registerLinkedEditingRangeProvider: (sel, provider) => register('linkedEditing', ext, sel, provider),
		registerCallHierarchyProvider: (sel, provider) => register('callHierarchy', ext, sel, provider),
		registerTypeHierarchyProvider: (sel, provider) => register('typeHierarchy', ext, sel, provider),
		registerEvaluatableExpressionProvider: (sel, provider) => register('evaluatable', ext, sel, provider),
		registerInlineValuesProvider: (sel, provider) => register('inlineValues', ext, sel, provider),
		registerDocumentDropEditProvider: (sel, provider) => register('drop', ext, sel, provider),
		registerDocumentPasteEditProvider: (sel, provider) => register('paste', ext, sel, provider),
	});

	host.makeWindowFeatures = (ext, base) => {
		const openTerminal = new EventEmitter();
		const closeTerminal = new EventEmitter();
		host.onTerminalClosed = id => {
			const t = host.terminals.get(id);
			if (t) { host.terminals.delete(id); t.exitStatus = { code: undefined, reason: 0 }; closeTerminal.fire(t); }
		};
		function createTerminal(nameOrOptions, shellPath, shellArgs) {
			const o = typeof nameOrOptions === 'object' && nameOrOptions !== null ? nameOrOptions : { name: nameOrOptions, shellPath, shellArgs };
			const id = host.nextId();
			const args = Array.isArray(o.shellArgs) ? o.shellArgs : (typeof o.shellArgs === 'string' ? [o.shellArgs] : []);
			rpc.notify('createTerminal', {
				id, name: o.name || ext.displayName, shellPath: o.shellPath || null, shellArgs: args,
				cwd: o.cwd ? (typeof o.cwd === 'string' ? o.cwd : o.cwd.fsPath) : null,
				env: o.env || {}, show: !o.hideFromUser,
			});
			const term = {
				name: o.name || ext.displayName,
				processId: Promise.resolve(undefined),
				creationOptions: o,
				exitStatus: undefined,
				state: { isInteractedWith: false },
				shellIntegration: undefined,
				sendText(text, addNewLine = true) { rpc.notify('terminalSendText', { id, text: String(text) + (addNewLine ? '\r' : '') }); },
				show(preserveFocus) { rpc.notify('terminalShow', { id, preserveFocus: !!preserveFocus }); },
				hide() { },
				dispose() { rpc.notify('terminalDispose', { id }); host.onTerminalClosed(id); },
			};
			host.terminals.set(id, term);
			host.activeTerminal = term;
			queueMicrotask(() => openTerminal.fire(term));
			return term;
		}
		host.makePanel = makePanel;
		return defineAll(base, {
			createTerminal,
			get terminals() { return [...host.terminals.values()]; },
			get activeTerminal() { return host.activeTerminal; },
			onDidOpenTerminal: openTerminal.event,
			onDidCloseTerminal: closeTerminal.event,
			onDidChangeActiveTerminal: types.noneEvent,
			onDidChangeTerminalState: types.noneEvent,
			registerTerminalLinkProvider: () => new Disposable(() => { }),
			registerTerminalProfileProvider: () => new Disposable(() => { }),
			registerTreeDataProvider(viewId, provider) { return createTreeView(viewId, { treeDataProvider: provider }); },
			createTreeView,
			createWebviewPanel(viewType, title, showOptions, options) {
				const column = typeof showOptions === 'object' && showOptions ? showOptions.viewColumn : showOptions;
				const preserveFocus = typeof showOptions === 'object' && showOptions ? !!showOptions.preserveFocus : false;
				return makePanel(ext, host.nextId(), viewType, title, column, preserveFocus, options, true);
			},
			registerWebviewViewProvider(viewId, provider, options) {
				host.webviewViewProviders.set(viewId, { provider, ext, options: options || {} });
				rpc.notify('registerWebviewView', { viewId, extension: ext.id });
				return new Disposable(() => host.webviewViewProviders.delete(viewId));
			},
			registerWebviewPanelSerializer(viewType, serializer) {
				host.serializers.set(viewType, { serializer, ext });
				return new Disposable(() => host.serializers.delete(viewType));
			},
			registerCustomEditorProvider(viewType, provider, options) {
				host.customEditors.set(viewType, { provider, ext, options: options || {} });
				rpc.notify('registerCustomEditor', { viewType, text: typeof provider.resolveCustomTextEditor === 'function', extension: ext.id });
				return new Disposable(() => host.customEditors.delete(viewType));
			},
		});

		function makePanel(ext, handle, viewType, title, column, preserveFocus, options, announce, state) {
				const webview = createWebview(ext, handle, options || {});
				const disposeEmitter = new EventEmitter(), viewState = new EventEmitter();
				let disposed = false, panelTitle = title, iconPath;
				const panel = {
					viewType, webview, options: options || {}, viewColumn: column || 1, active: !preserveFocus, visible: true,
					get title() { return panelTitle; },
					set title(v) { panelTitle = String(v); rpc.notify('webviewSetTitle', { handle, title: panelTitle }); },
					get iconPath() { return iconPath; }, set iconPath(v) { iconPath = v; },
					onDidDispose: disposeEmitter.event, onDidChangeViewState: viewState.event,
					reveal(_column, preserve) { rpc.notify('webviewReveal', { handle, preserveFocus: !!preserve }); },
					dispose() {
						if (disposed) { return; }
						disposed = true;
						rpc.notify('webviewDispose', { handle });
						host.webviews.delete(handle);
						disposeEmitter.fire();
					},
				};
				const entry = host.webviews.get(handle);
				entry.onDisposed = () => { if (!disposed) { disposed = true; host.webviews.delete(handle); disposeEmitter.fire(); } };
				entry.onViewState = (active, visible) => {
					if (panel.active !== active || panel.visible !== visible) { panel.active = active; panel.visible = visible; viewState.fire({ webviewPanel: panel }); }
				};
				if (announce) {
					rpc.notify('webviewCreate', { handle, kind: 'panel', viewType, title: String(title), extension: ext.id, viewColumn: column || 1, preserveFocus, state, options: webviewOptions(ext, options || {}) });
				}
				return panel;
		}

		function createTreeView(viewId, options) {
			const provider = options.treeDataProvider;
			const tree = { provider, handles: new Map(), nextHandle: 1 };
			const vis = new EventEmitter(), sel = new EventEmitter(), exp = new EventEmitter(), col = new EventEmitter(), chk = new EventEmitter();
			const sub = provider.onDidChangeTreeData ? provider.onDidChangeTreeData(() => rpc.notify('treeDataChanged', { viewId })) : null;
			host.trees.set(viewId, tree);
			rpc.notify('registerTreeView', { viewId, extension: ext.id });
			const view = {
				visible: true, selection: [], message: undefined, title: undefined, description: undefined, badge: undefined,
				onDidChangeVisibility: vis.event, onDidChangeSelection: sel.event, onDidExpandElement: exp.event,
				onDidCollapseElement: col.event, onDidChangeCheckboxState: chk.event,
				async reveal() { },
				dispose() { sub && sub.dispose(); host.trees.delete(viewId); },
			};
			tree.view = view;
			return view;
		}
	};

	// ---- webviews: the page lives in a native webview of the workbench; this side keeps the API objects ----
	const origin = () => host.init.webviewOrigin || 'http://sabicode-webview.localhost';
	/** `localResourceRoots` default to the extension folder and the workspace folders (`WebviewOptions`). */
	function webviewOptions(ext, o) {
		const roots = o.localResourceRoots
			? o.localResourceRoots.map(u => (typeof u === 'string' ? u : u.fsPath))
			: [ext.location, ...(host.init.workspaceFolders || [])];
		return { enableScripts: !!o.enableScripts, enableForms: o.enableForms !== false, localResourceRoots: roots };
	}
	function createWebview(ext, handle, options) {
		const onMessage = new EventEmitter();
		let html = '';
		let opts = options || {};
		const [, scheme, authority] = /^([a-z][a-z0-9+.-]*):\/\/([^/]+)/i.exec(origin()) || [];
		const webview = {
			get html() { return html; },
			set html(v) { html = String(v ?? ''); rpc.notify('webviewSetHtml', { handle, html }); },
			get options() { return opts; },
			set options(v) { opts = v || {}; rpc.notify('webviewSetOptions', { handle, options: webviewOptions(ext, opts) }); },
			get cspSource() { return origin(); },
			onDidReceiveMessage: onMessage.event,
			async postMessage(message) { rpc.notify('webviewPostMessage', { handle, message }); return true; },
			asWebviewUri(uri) {
				const p = uri.fsPath.replace(/\\/g, '/').replace(/^\/+/, '');
				return Uri.from({ scheme, authority, path: `/${handle}/res/${p}` });
			},
		};
		host.webviews.set(handle, { webview, onMessage });
		return webview;
	}

	host.makeScmApi = ext => ({
		get inputBox() { return { value: '', placeholder: '', onDidChange: types.noneEvent }; },
		createSourceControl(id, label, rootUri) {
			const handle = host.nextId();
			const groups = [];
			let scheduled = false;
			const flush = () => {
				scheduled = false;
				rpc.notify('scmUpdate', {
					handle, id, label, root: rootUri ? rootUri.fsPath : null, count: sc.count,
					placeholder: sc.inputBox.placeholder, acceptCommand: sc.acceptInputCommand ? { command: sc.acceptInputCommand.command, arguments: sc.acceptInputCommand.arguments } : null,
					groups: groups.filter(g => !g.disposed && !(g.hideWhenEmpty && !g.resourceStates.length)).map(g => ({
						id: g.id, label: g.label,
						resources: g.resourceStates.map(r => ({
							fsPath: r.resourceUri.fsPath,
							tooltip: r.decorations?.tooltip || '',
							strikeThrough: !!r.decorations?.strikeThrough,
							faded: !!r.decorations?.faded,
							command: r.command ? { command: r.command.command, arguments: (r.command.arguments || []).map(host.toWire) } : null,
						})),
					})),
				});
			};
			const update = () => { if (!scheduled) { scheduled = true; queueMicrotask(flush); } };
			const inputBox = { value: '', placeholder: '', enabled: true, visible: true, onDidChange: types.noneEvent };
			const sc = {
				id, label, rootUri, inputBox, count: undefined, quickDiffProvider: undefined, commitTemplate: undefined,
				acceptInputCommand: undefined, statusBarCommands: undefined,
				createResourceGroup(gid, glabel) {
					const g = { id: gid, label: glabel, hideWhenEmpty: false, disposed: false, _states: [] };
					Object.defineProperty(g, 'resourceStates', { get: () => g._states, set: v => { g._states = v || []; update(); } });
					g.dispose = () => { g.disposed = true; update(); };
					groups.push(g);
					update();
					return g;
				},
				dispose() { rpc.notify('scmDispose', { handle }); },
			};
			host.sourceControls.set(handle, sc);
			update();
			return sc;
		},
	});
}

module.exports = { install, normalizeSelector };
