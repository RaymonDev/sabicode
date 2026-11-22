// The `vscode` module given to each extension (`require('vscode')`), modeled on
// reference/vscode/src/vs/workbench/api/common/extHost.api.impl.ts (`createApiFactoryAndRegisterActors`).
// Implemented here: commands, window (messages, quick pick, input box, status bar, output channels,
// active editor + edit), workspace (configuration, folders, documents, fs, applyEdit), languages
// (diagnostics), env, extensions. Unimplemented members are no-op stubs (logged once) so extensions
// still activate; providers are accepted and kept for later phases.
'use strict';

const fs = require('fs');
const path = require('path');
const types = require('./types');
const { Disposable, EventEmitter, Uri, Position, Range, Selection, TextEdit } = types;

// ---------------------------------------------------------------------------------------------
// Documents (`extHostDocumentData.ts`)
// ---------------------------------------------------------------------------------------------

class DocumentData {
	constructor(host, uri, languageId, version, text) {
		this._host = host;
		this.uri = uri;
		this.languageId = languageId;
		this.version = version;
		this.isDirty = false;
		this.isClosed = false;
		this.setText(text);
		const that = this;
		this.document = Object.freeze({
			get uri() { return that.uri; },
			get fileName() { return that.uri.fsPath; },
			get isUntitled() { return that.uri.scheme === 'untitled'; },
			get languageId() { return that.languageId; },
			get version() { return that.version; },
			get isClosed() { return that.isClosed; },
			get isDirty() { return that.isDirty; },
			get eol() { return that.eol; },
			get lineCount() { return that.lines.length; },
			get encoding() { return 'utf8'; },
			save() { return host.rpc.request('saveDocument', { uri: that.uri.toString() }); },
			getText(range) { return range ? that.getText(range) : that.text; },
			lineAt(lineOrPos) { return that.lineAt(typeof lineOrPos === 'number' ? lineOrPos : lineOrPos.line); },
			offsetAt(pos) { return that.offsetAt(pos); },
			positionAt(offset) { return that.positionAt(offset); },
			validateRange(r) { return new Range(that.validatePosition(r.start), that.validatePosition(r.end)); },
			validatePosition(p) { return that.validatePosition(p); },
			getWordRangeAtPosition(pos, regex) { return that.getWordRangeAtPosition(pos, regex); },
		});
	}
	setText(text) {
		this.text = text;
		this.eol = text.includes('\r\n') ? types.EndOfLine.CRLF : types.EndOfLine.LF;
		this.lines = text.split(/\r\n|\r|\n/);
		this._lineStarts = undefined;
	}
	lineStarts() {
		if (!this._lineStarts) {
			const starts = [0];
			const re = /\r\n|\r|\n/g;
			let m;
			while ((m = re.exec(this.text))) { starts.push(m.index + m[0].length); }
			this._lineStarts = starts;
		}
		return this._lineStarts;
	}
	validatePosition(p) {
		let line = Math.max(0, Math.min(p.line, this.lines.length - 1));
		let ch = Math.max(0, Math.min(p.character, this.lines[line].length));
		if (p.line >= this.lines.length) { line = this.lines.length - 1; ch = this.lines[line].length; }
		return new Position(line, ch);
	}
	offsetAt(p) {
		p = this.validatePosition(p);
		return this.lineStarts()[p.line] + p.character;
	}
	positionAt(offset) {
		offset = Math.max(0, Math.min(Math.floor(offset), this.text.length));
		const starts = this.lineStarts();
		let lo = 0, hi = starts.length - 1;
		while (lo < hi) {
			const mid = (lo + hi + 1) >> 1;
			if (starts[mid] <= offset) { lo = mid; } else { hi = mid - 1; }
		}
		return new Position(lo, Math.min(offset - starts[lo], this.lines[lo].length));
	}
	getText(range) {
		const r = Range.of(range);
		return this.text.substring(this.offsetAt(r.start), this.offsetAt(r.end));
	}
	lineAt(line) {
		if (line < 0 || line >= this.lines.length) { throw new Error('Illegal value for `line`'); }
		const text = this.lines[line];
		const firstNonWs = /^\s*/.exec(text)[0].length;
		const range = new Range(line, 0, line, text.length);
		const rangeIncludingLineBreak = line < this.lines.length - 1 ? new Range(line, 0, line + 1, 0) : range;
		return Object.freeze({
			lineNumber: line, text, range, rangeIncludingLineBreak,
			firstNonWhitespaceCharacterIndex: firstNonWs,
			isEmptyOrWhitespace: firstNonWs === text.length,
		});
	}
	getWordRangeAtPosition(pos, regex) {
		const p = this.validatePosition(pos);
		const text = this.lines[p.line];
		const re = regex ? new RegExp(regex.source, regex.flags.includes('g') ? regex.flags : regex.flags + 'g')
			: /(-?\d*\.\d\w*)|([^`~!@#$%^&*()\-=+[{\]}\\|;:'",.<>/?\s]+)/g;
		let m;
		while ((m = re.exec(text))) {
			if (m.index <= p.character && p.character <= m.index + m[0].length && m[0].length > 0) {
				return new Range(p.line, m.index, p.line, m.index + m[0].length);
			}
			if (m[0].length === 0) { re.lastIndex++; }
		}
		return undefined;
	}
}

function serializeRange(r) {
	r = Range.of(r);
	return [r.start.line, r.start.character, r.end.line, r.end.character];
}

// ---------------------------------------------------------------------------------------------
// Memento (`extHostMemento.ts`) backed by a JSON file
// ---------------------------------------------------------------------------------------------

class FileMemento {
	constructor(file) {
		this._file = file;
		try { this._data = JSON.parse(fs.readFileSync(file, 'utf8')); } catch { this._data = {}; }
	}
	keys() { return Object.keys(this._data); }
	get(key, defaultValue) { return Object.prototype.hasOwnProperty.call(this._data, key) ? this._data[key] : defaultValue; }
	update(key, value) {
		if (value === undefined) { delete this._data[key]; } else { this._data[key] = value; }
		try { fs.mkdirSync(path.dirname(this._file), { recursive: true }); fs.writeFileSync(this._file, JSON.stringify(this._data, null, 2)); } catch { /* ignore */ }
		return Promise.resolve();
	}
	setKeysForSync() { }
}

// ---------------------------------------------------------------------------------------------
// Stub fallback (`Proxy`): unknown API members never crash activation
// ---------------------------------------------------------------------------------------------

function withStubs(host, ns, target) {
	return new Proxy(target, {
		get(obj, prop) {
			if (prop in obj || typeof prop === 'symbol') { return obj[prop]; }
			const name = `${ns}.${String(prop)}`;
			host.warnOnce(name, `SabiCode: vscode.${name} is not implemented yet (stubbed)`);
			if (/^onDid|^onWill/.test(String(prop))) { return types.noneEvent; }
			return (..._args) => new Disposable(() => { });
		},
	});
}

// ---------------------------------------------------------------------------------------------
// API factory
// ---------------------------------------------------------------------------------------------

function createApi(host, ext) {
	const rpc = host.rpc;

	// ---- commands (`extHostCommands.ts`) ----
	const commands = {
		registerCommand(id, callback, thisArg) {
			host.commands.set(id, { callback, thisArg, ext: ext.id });
			rpc.notify('registerCommand', { id, extension: ext.id });
			return new Disposable(() => {
				if (host.commands.get(id)?.callback === callback) {
					host.commands.delete(id);
					rpc.notify('unregisterCommand', { id });
				}
			});
		},
		registerTextEditorCommand(id, callback, thisArg) {
			return commands.registerCommand(id, (...args) => {
				const editor = host.activeTextEditor();
				if (!editor) { return; }
				return editor.edit(edit => callback.call(thisArg, editor, edit, ...args));
			});
		},
		executeCommand(id, ...args) { return host.executeCommand(id, args); },
		getCommands(filterInternal) {
			return rpc.request('getCommands', {}).then(builtins => {
				const all = new Set([...(builtins || []), ...host.commands.keys()]);
				return [...all].filter(c => !filterInternal || !c.startsWith('_'));
			});
		},
	};

	// ---- window ----
	function showMessage(severity, message, rest) {
		let options = {};
		let items = rest;
		if (rest.length && rest[0] && typeof rest[0] === 'object' && !('title' in rest[0])) {
			options = rest[0]; items = rest.slice(1);
		}
		const labels = items.map(i => (typeof i === 'string' ? i : i.title));
		return rpc.request('showMessage', { severity, message: String(message), modal: !!options.modal, detail: options.detail, items: labels, source: ext.displayName })
			.then(idx => (typeof idx === 'number' ? items[idx] : undefined));
	}

	function createStatusBarItem(idOrAlignment, alignmentOrPriority, maybePriority) {
		let id = `${ext.id}.statusbar.${host.nextId()}`;
		let alignment = types.StatusBarAlignment.Left;
		let priority;
		if (typeof idOrAlignment === 'string') {
			id = idOrAlignment; alignment = alignmentOrPriority ?? alignment; priority = maybePriority;
		} else {
			alignment = idOrAlignment ?? alignment; priority = alignmentOrPriority;
		}
		const state = { id, alignment, priority: priority ?? 0, text: '', tooltip: undefined, command: undefined, visible: false, name: undefined, color: undefined, backgroundColor: undefined, accessibilityInformation: undefined };
		let scheduled = false;
		const flush = () => {
			scheduled = false;
			const cmd = state.command;
			rpc.notify('statusBarItem', {
				id: state.id, alignment: state.alignment === types.StatusBarAlignment.Right ? 'right' : 'left', priority: state.priority,
				text: state.text, tooltip: typeof state.tooltip === 'string' ? state.tooltip : state.tooltip?.value,
				command: typeof cmd === 'string' ? cmd : cmd?.command, args: typeof cmd === 'object' ? cmd.arguments : undefined,
				visible: state.visible, extension: ext.id,
			});
		};
		const update = () => { if (!scheduled) { scheduled = true; queueMicrotask(flush); } };
		const item = {
			get id() { return state.id; },
			get alignment() { return state.alignment; },
			get priority() { return state.priority; },
			show() { state.visible = true; update(); },
			hide() { state.visible = false; update(); },
			dispose() { rpc.notify('statusBarItemDispose', { id: state.id }); },
		};
		for (const key of ['text', 'tooltip', 'command', 'name', 'color', 'backgroundColor', 'accessibilityInformation']) {
			Object.defineProperty(item, key, { get: () => state[key], set: v => { state[key] = v; update(); }, enumerable: true });
		}
		return item;
	}

	function createOutputChannel(name, languageIdOrOptions) {
		const isLog = typeof languageIdOrOptions === 'object' && languageIdOrOptions?.log;
		const send = (op, text) => rpc.notify('output', { channel: name, op, text });
		const ch = {
			name,
			append(v) { send('append', String(v)); },
			appendLine(v) { send('append', String(v) + '\n'); },
			replace(v) { send('replace', String(v)); },
			clear() { send('clear', ''); },
			show() { send('show', ''); },
			hide() { },
			dispose() { send('dispose', ''); },
		};
		if (isLog) {
			const emitter = new EventEmitter();
			const log = level => (msg, ...args) => {
				const text = [msg, ...args].map(a => (a instanceof Error ? a.stack || a.message : typeof a === 'object' ? JSON.stringify(a) : String(a))).join(' ');
				ch.appendLine(`${new Date().toISOString().replace('T', ' ').replace('Z', '')} [${level}] ${text}`);
			};
			Object.assign(ch, { logLevel: types.LogLevel.Info, onDidChangeLogLevel: emitter.event, trace: log('trace'), debug: log('debug'), info: log('info'), warn: log('warning'), error: log('error') });
		}
		return ch;
	}

	const window = withStubs(host, 'window', host.makeWindowFeatures(ext, {
		showInformationMessage: (m, ...r) => showMessage('info', m, r),
		showWarningMessage: (m, ...r) => showMessage('warning', m, r),
		showErrorMessage: (m, ...r) => showMessage('error', m, r),
		async showQuickPick(items, options = {}) {
			items = await items;
			const labels = items.map(i => (typeof i === 'string' ? { label: i } : { label: i.label, description: i.description, detail: i.detail }));
			const res = await rpc.request('quickPick', { items: labels, placeHolder: options.placeHolder || options.title, canPickMany: !!options.canPickMany });
			if (res === null || res === undefined) { return undefined; }
			return options.canPickMany ? res.map(i => items[i]) : items[res];
		},
		async showInputBox(options = {}) {
			for (; ;) {
				const value = await rpc.request('inputBox', { prompt: options.prompt || options.title, placeHolder: options.placeHolder, value: options.value, password: !!options.password });
				if (value === null || value === undefined) { return undefined; }
				const err = options.validateInput ? await options.validateInput(value) : undefined;
				if (!err) { return value; }
				await showMessage('error', typeof err === 'string' ? err : err.message, []);
				options = { ...options, value };
			}
		},
		createStatusBarItem,
		setStatusBarMessage(text, hideAfterOrThenable) {
			rpc.notify('statusMessage', { text: String(text) });
			if (typeof hideAfterOrThenable === 'number') { setTimeout(() => rpc.notify('statusMessage', { text: '' }), hideAfterOrThenable); }
			return new Disposable(() => rpc.notify('statusMessage', { text: '' }));
		},
		createOutputChannel,
		withProgress(options, task) {
			const title = options.title || '';
			if (title) { rpc.notify('statusMessage', { text: title + '…' }); }
			const src = new types.CancellationTokenSource();
			return Promise.resolve(task({ report: p => { if (p && p.message) { rpc.notify('statusMessage', { text: `${title} ${p.message}`.trim() }); } } }, src.token))
				.finally(() => { if (title) { rpc.notify('statusMessage', { text: '' }); } });
		},
		get activeTextEditor() { return host.activeTextEditor(); },
		get visibleTextEditors() { const e = host.activeTextEditor(); return e ? [e] : []; },
		onDidChangeActiveTextEditor: host.emitters.activeEditor.event,
		onDidChangeVisibleTextEditors: host.emitters.visibleEditors.event,
		onDidChangeTextEditorSelection: host.emitters.selection.event,
		onDidChangeWindowState: types.noneEvent,
		state: { focused: true, active: true },
		async showTextDocument(docOrUri, _options) {
			const uri = Uri.isUri(docOrUri) ? docOrUri : docOrUri.uri;
			await rpc.request('openFile', { uri: uri.toString(), fsPath: uri.fsPath });
			return host.waitForEditor(uri);
		},
		createTextEditorDecorationType() { return { key: `deco${host.nextId()}`, dispose() { } }; },
		registerTreeDataProvider() { return new Disposable(() => { }); },
		createTreeView() { const e = new EventEmitter(); return { visible: false, onDidChangeVisibility: e.event, onDidChangeSelection: e.event, onDidExpandElement: e.event, onDidCollapseElement: e.event, reveal: async () => { }, dispose() { } }; },
		registerWebviewViewProvider() { return new Disposable(() => { }); },
		registerUriHandler() { return new Disposable(() => { }); },
		get activeColorTheme() { return { kind: types.ColorThemeKind.Dark }; },
		onDidChangeActiveColorTheme: types.noneEvent,
		get terminals() { return []; },
		get tabGroups() { return { all: [], activeTabGroup: { tabs: [], isActive: true }, onDidChangeTabs: types.noneEvent, onDidChangeTabGroups: types.noneEvent }; },
	}));

	// ---- workspace ----
	const configuration = section => {
		const prefix = section ? section + '.' : '';
		const lookup = key => {
			const full = prefix + key;
			if (Object.prototype.hasOwnProperty.call(host.config, full)) { return host.config[full]; }
			// Object-valued sections: collect `full.*` keys.
			const obj = {};
			let found = false;
			for (const [k, v] of Object.entries(host.config)) {
				if (k.startsWith(full + '.')) { found = true; setPath(obj, k.substring(full.length + 1).split('.'), v); }
			}
			return found ? obj : undefined;
		};
		const cfg = {
			get(key, defaultValue) { const v = lookup(key); return v === undefined ? defaultValue : v; },
			has(key) { return lookup(key) !== undefined; },
			inspect(key) { return { key: prefix + key, defaultValue: lookup(key), globalValue: undefined, workspaceValue: undefined }; },
			update(key, value, target) {
				return rpc.request('updateConfiguration', { key: prefix + key, value, target: target === false || target === 2 ? 'workspace' : 'user' });
			},
		};
		// Direct property access (`config.someKey`) like VS Code's frozen configuration object.
		return new Proxy(cfg, { get: (o, p) => (p in o || typeof p === 'symbol' ? o[p] : lookup(String(p))) });
	};

	const workspace = withStubs(host, 'workspace', {
		getConfiguration: configuration,
		onDidChangeConfiguration: host.emitters.configuration.event,
		get workspaceFolders() { return host.workspaceFolders(); },
		get rootPath() { return host.workspaceFolders()?.[0]?.uri.fsPath; },
		get name() { return host.workspaceFolders()?.[0]?.name; },
		get workspaceFile() { return undefined; },
		getWorkspaceFolder(uri) { return host.workspaceFolders()?.find(f => uri.fsPath.toLowerCase().startsWith(f.uri.fsPath.toLowerCase())); },
		asRelativePath(pathOrUri, includeFolder) {
			const p = typeof pathOrUri === 'string' ? pathOrUri : pathOrUri.fsPath;
			const folder = host.workspaceFolders()?.[0];
			if (!folder) { return p; }
			const rel = path.relative(folder.uri.fsPath, p);
			if (rel.startsWith('..')) { return p; }
			return (includeFolder ? folder.name + '/' : '') + rel.replace(/\\/g, '/');
		},
		onDidChangeWorkspaceFolders: types.noneEvent,
		get textDocuments() { return [...host.documents.values()].map(d => d.document); },
		onDidOpenTextDocument: host.emitters.openDocument.event,
		onDidCloseTextDocument: host.emitters.closeDocument.event,
		onDidChangeTextDocument: host.emitters.changeDocument.event,
		onDidSaveTextDocument: host.emitters.saveDocument.event,
		onWillSaveTextDocument: types.noneEvent,
		async openTextDocument(arg) {
			if (arg && typeof arg === 'object' && !Uri.isUri(arg)) {
				const uri = Uri.from({ scheme: 'untitled', path: `Untitled-${host.nextId()}` });
				const d = new DocumentData(host, uri, arg.language || 'plaintext', 1, arg.content || '');
				host.documents.set(uri.toString(), d);
				return d.document;
			}
			const uri = typeof arg === 'string' ? Uri.file(arg) : arg;
			const existing = host.documents.get(uri.toString());
			if (existing) { return existing.document; }
			const text = await fs.promises.readFile(uri.fsPath, 'utf8');
			const lang = await rpc.request('languageOf', { fsPath: uri.fsPath }).catch(() => 'plaintext');
			const d = new DocumentData(host, uri, lang || 'plaintext', 1, text);
			host.documents.set(uri.toString(), d);
			return d.document;
		},
		async applyEdit(wsEdit) {
			const entries = wsEdit.entries();
			for (const [uri, edits] of entries) {
				const ok = await rpc.request('applyEdits', { uri: uri.toString(), fsPath: uri.fsPath, edits: edits.map(e => ({ range: serializeRange(e.range), text: e.newText })) });
				if (!ok) { return false; }
			}
			return true;
		},
		async findFiles(include, exclude, maxResults) {
			const pattern = typeof include === 'string' ? include : include?.pattern;
			const res = await rpc.request('findFiles', { include: pattern, exclude: typeof exclude === 'string' ? exclude : exclude?.pattern, maxResults });
			return (res || []).map(p => Uri.file(p));
		},
		async saveAll() { return rpc.request('executeCommand', { id: 'workbench.action.files.saveAll', args: [] }).then(() => true, () => false); },
		createFileSystemWatcher() {
			const e = new EventEmitter();
			return { onDidCreate: e.event, onDidChange: e.event, onDidDelete: e.event, ignoreCreateEvents: false, ignoreChangeEvents: false, ignoreDeleteEvents: false, dispose() { } };
		},
		registerTextDocumentContentProvider() { return new Disposable(() => { }); },
		get isTrusted() { return true; },
		onDidGrantWorkspaceTrust: types.noneEvent,
		fs: {
			// Local files only: the host runs next to the files (`MainThreadFileSystem` for `file:`).
			async stat(uri) { const s = await fs.promises.stat(uri.fsPath); return { type: s.isDirectory() ? 2 : 1, ctime: s.ctimeMs, mtime: s.mtimeMs, size: s.size }; },
			async readDirectory(uri) { const e = await fs.promises.readdir(uri.fsPath, { withFileTypes: true }); return e.map(d => [d.name, d.isDirectory() ? 2 : 1]); },
			async createDirectory(uri) { await fs.promises.mkdir(uri.fsPath, { recursive: true }); },
			async readFile(uri) { return new Uint8Array(await fs.promises.readFile(uri.fsPath)); },
			async writeFile(uri, content) { await fs.promises.mkdir(path.dirname(uri.fsPath), { recursive: true }); await fs.promises.writeFile(uri.fsPath, content); },
			async delete(uri, options) { await fs.promises.rm(uri.fsPath, { recursive: !!options?.recursive, force: true }); },
			async rename(a, b) { await fs.promises.rename(a.fsPath, b.fsPath); },
			async copy(a, b) { await fs.promises.cp(a.fsPath, b.fsPath, { recursive: true }); },
			isWritableFileSystem(scheme) { return scheme === 'file'; },
		},
	});

	// ---- languages ----
	const diagnosticsCollections = new Map();
	const languages = withStubs(host, 'languages', host.makeLanguagesApi(ext, {
		createDiagnosticCollection(name = ext.id) {
			const entries = new Map();
			const publish = uri => rpc.notify('diagnostics', {
				owner: name, uri: uri.toString(), fsPath: uri.fsPath,
				items: (entries.get(uri.toString()) || []).map(d => ({
					range: serializeRange(d.range), message: d.message, severity: d.severity ?? 0,
					source: d.source || name, code: d.code === undefined ? undefined : String(typeof d.code === 'object' ? d.code.value : d.code),
				})),
			});
			const coll = {
				name,
				set(uriOrEntries, diags) {
					if (Array.isArray(uriOrEntries)) {
						for (const [u, d] of uriOrEntries) { entries.set(u.toString(), d || []); publish(u); }
					} else {
						entries.set(uriOrEntries.toString(), diags || []);
						publish(uriOrEntries);
					}
				},
				delete(uri) { entries.delete(uri.toString()); publish(uri); },
				clear() { for (const k of [...entries.keys()]) { entries.delete(k); publish(Uri.parse(k)); } },
				get(uri) { return entries.get(uri.toString()); },
				has(uri) { return entries.has(uri.toString()); },
				forEach(cb) { for (const [k, v] of entries) { cb(Uri.parse(k), v, coll); } },
				dispose() { coll.clear(); diagnosticsCollections.delete(name); },
				[Symbol.iterator]: function* () { for (const [k, v] of entries) { yield [Uri.parse(k), v]; } },
			};
			diagnosticsCollections.set(name, coll);
			return coll;
		},
		getDiagnostics() { return []; },
		onDidChangeDiagnostics: types.noneEvent,
		getLanguages() { return rpc.request('getLanguages', {}); },
		async setTextDocumentLanguage(doc, languageId) { const d = host.documents.get(doc.uri.toString()); if (d) { d.languageId = languageId; } return doc; },
		match(selector, doc) {
			const sels = Array.isArray(selector) ? selector : [selector];
			return sels.some(s => (typeof s === 'string' ? s === doc.languageId || s === '*' : (!s.language || s.language === doc.languageId) && (!s.scheme || s.scheme === doc.uri.scheme))) ? 10 : 0;
		},
		setLanguageConfiguration() { return new Disposable(() => { }); },
	}));

	// ---- env ----
	const env = withStubs(host, 'env', {
		appName: 'SabiCode',
		appRoot: path.dirname(__dirname),
		appHost: 'desktop',
		uriScheme: 'sabicode',
		language: 'en',
		machineId: host.init.machineId,
		sessionId: host.init.sessionId,
		remoteName: undefined,
		shell: process.env.ComSpec || process.env.SHELL || '',
		uiKind: types.UIKind.Desktop,
		isTelemetryEnabled: false,
		onDidChangeTelemetryEnabled: types.noneEvent,
		isNewAppInstall: false,
		logLevel: types.LogLevel.Info,
		onDidChangeLogLevel: types.noneEvent,
		clipboard: {
			readText: () => rpc.request('clipboardRead', {}),
			writeText: text => rpc.request('clipboardWrite', { text: String(text) }),
		},
		openExternal: uri => rpc.request('openExternal', { uri: uri.toString(true) }),
		asExternalUri: async uri => uri,
		createTelemetryLogger: () => ({ logUsage() { }, logError() { }, dispose() { }, onDidChangeEnableStates: types.noneEvent, isUsageEnabled: false, isErrorsEnabled: false }),
	});

	// ---- extensions ----
	const extensions = withStubs(host, 'extensions', {
		getExtension(id) { return host.extensionApi(id); },
		get all() { return host.allExtensionApis(); },
		onDidChange: types.noneEvent,
	});

	const api = {
		version: host.init.productVersion,
		...types,
		commands,
		window,
		workspace,
		languages,
		env,
		extensions,
		debug: withStubs(host, 'debug', { activeDebugSession: undefined, breakpoints: [] }),
		tasks: withStubs(host, 'tasks', { taskExecutions: [] }),
		scm: withStubs(host, 'scm', host.makeScmApi(ext)),
		comments: withStubs(host, 'comments', {}),
		authentication: withStubs(host, 'authentication', {}),
		notebooks: withStubs(host, 'notebooks', {}),
		tests: withStubs(host, 'tests', {}),
		l10n: { t: (msg, ...args) => (typeof msg === 'string' ? msg : msg.message).replace(/\{(\d+)\}/g, (_, i) => String(args[i])), bundle: undefined, uri: undefined },
	};
	// Everything else `vscode.d.ts` exports at runtime (api-surface.json, generated from the definition):
	// enums with their real values, minimal classes and stub namespaces, so `import { X } from 'vscode'` links.
	for (const [name, values] of Object.entries(apiSurface.enums)) {
		if (!(name in api)) { api[name] = Object.freeze({ ...values }); }
	}
	for (const name of apiSurface.classes) {
		if (!(name in api)) {
			api[name] = { [name]: class { constructor(...args) { this._args = args; host.warnOnce(`class:${name}`, `SabiCode: vscode.${name} is not implemented yet (stubbed)`); } } }[name];
		}
	}
	for (const name of apiSurface.namespaces) {
		if (!(name in api)) { api[name] = withStubs(host, name, {}); }
	}
	return withStubs(host, 'vscode', api);
}

const apiSurface = require('./api-surface.json');

function setPath(obj, parts, value) {
	let o = obj;
	for (let i = 0; i < parts.length - 1; i++) { o = o[parts[i]] = o[parts[i]] || {}; }
	o[parts[parts.length - 1]] = value;
}

module.exports = { createApi, DocumentData, FileMemento, serializeRange };
