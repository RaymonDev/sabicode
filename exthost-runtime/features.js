// Tier 2–4 API surface of the extension host: language feature providers (`extHostLanguageFeatures.ts`),
// tree views (`extHostTreeViews.ts`), terminals (`extHostTerminalService.ts`), source control
// (`extHostSCM.ts`) and webview stubs (`extHostWebview*.ts`; no rendering engine yet).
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

// ---------------------------------------------------------------------------------------------
// Feature registry
// ---------------------------------------------------------------------------------------------

function install(host) {
	const rpc = host.rpc;
	host.providers = new Map(); // handle -> { kind, selectors, provider, triggers, ext }
	host.trees = new Map(); // viewId -> { provider, handles: Map, nextHandle, emitterSub, view }
	host.terminals = new Map(); // id -> terminal object
	host.sourceControls = new Map();

	function register(kind, ext, selector, provider, triggers = [], extra = {}) {
		const handle = host.nextId();
		const selectors = normalizeSelector(selector);
		host.providers.set(handle, { kind, selectors, provider, triggers, ext: ext.id, extra });
		rpc.notify('registerProvider', { handle, kind, selectors, triggerCharacters: triggers, extension: ext.id });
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
		registerSignatureHelpProvider: (sel, provider, ...rest) => register('signatureHelp', ext, sel, provider),
		registerDocumentHighlightProvider: (sel, provider) => register('documentHighlight', ext, sel, provider),
		registerDocumentLinkProvider: (sel, provider) => register('documentLink', ext, sel, provider),
		registerColorProvider: (sel, provider) => register('color', ext, sel, provider),
		registerFoldingRangeProvider: (sel, provider) => register('folding', ext, sel, provider),
		registerSelectionRangeProvider: (sel, provider) => register('selectionRange', ext, sel, provider),
		registerTypeDefinitionProvider: (sel, provider) => register('typeDefinition', ext, sel, provider),
		registerImplementationProvider: (sel, provider) => register('implementation', ext, sel, provider),
		registerDeclarationProvider: (sel, provider) => register('declaration', ext, sel, provider),
		registerInlayHintsProvider: (sel, provider) => register('inlayHints', ext, sel, provider),
		registerDocumentSemanticTokensProvider: (sel, provider) => register('semanticTokens', ext, sel, provider),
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
				host.warnOnce('webview', `SabiCode: webviews are not rendered yet ('${viewType}' from ${ext.id})`);
				return webviewPanelStub(viewType, title, options);
			},
			registerWebviewViewProvider(viewId) { host.warnOnce('webviewView:' + viewId, `SabiCode: webview views are not rendered yet ('${viewId}')`); return new Disposable(() => { }); },
			registerWebviewPanelSerializer() { return new Disposable(() => { }); },
			registerCustomEditorProvider() { return new Disposable(() => { }); },
		});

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

	function webviewPanelStub(viewType, title, options) {
		const dispose = new EventEmitter();
		const webview = {
			html: '', options: options || {}, cspSource: 'vscode-resource:',
			onDidReceiveMessage: types.noneEvent,
			postMessage: async () => false,
			asWebviewUri: uri => uri,
		};
		return {
			viewType, title, webview, options: options || {}, viewColumn: types.ViewColumn.One, active: false, visible: false, iconPath: undefined,
			onDidDispose: dispose.event, onDidChangeViewState: types.noneEvent,
			reveal() { }, dispose() { dispose.fire(); },
		};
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
