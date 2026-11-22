// SabiCode extension host: a Node.js sidecar that loads VS Code extensions and talks to the Rust
// workbench over newline-delimited JSON-RPC on stdin/stdout. Ported in spirit from
// reference/vscode/src/vs/workbench/api/node/extensionHostProcess.ts (process entry, console forwarding),
// .../common/extHostExtensionService.ts (activation by event, extension context) and
// .../node/extHostExtensionService.ts (`require('vscode')` interception via `Module._load`).
//
// Messages: {kind:'req', id, method, params} | {kind:'res', id, result?, error?} | {kind:'notify', method, params}
'use strict';

const fs = require('fs');
const path = require('path');
const Module = require('module');
const readline = require('readline');
const types = require('./types');
const { createApi, DocumentData, FileMemento } = require('./api');
const features = require('./features');
const { Uri, Selection, Position, EventEmitter } = types;

// ---------------------------------------------------------------------------------------------
// RPC
// ---------------------------------------------------------------------------------------------

const rawWrite = process.stdout.write.bind(process.stdout);
const send = msg => rawWrite(JSON.stringify(msg) + '\n');
let nextReqId = 1;
const pending = new Map();

const rpc = {
	notify(method, params) { send({ kind: 'notify', method, params }); },
	request(method, params) {
		const id = nextReqId++;
		send({ kind: 'req', id, method, params });
		return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
	},
};

function log(level, ...args) {
	const text = args.map(a => (a instanceof Error ? (a.stack || a.message) : typeof a === 'object' ? safeJson(a) : String(a))).join(' ');
	rpc.notify('log', { level, text });
}
function safeJson(v) { try { return JSON.stringify(v); } catch { return String(v); } }

// Extensions must never write to our protocol stream (`extHostConsoleForwarder.ts` does the same).
console.log = (...a) => log('info', ...a);
console.info = (...a) => log('info', ...a);
console.warn = (...a) => log('warning', ...a);
console.error = (...a) => log('error', ...a);
console.debug = (...a) => log('debug', ...a);
process.stdout.write = (chunk, ...rest) => { log('info', String(chunk).replace(/\n$/, '')); const cb = rest.find(r => typeof r === 'function'); if (cb) { cb(); } return true; };
process.on('uncaughtException', e => log('error', 'Uncaught exception:', e));
process.on('unhandledRejection', e => log('error', 'Unhandled rejection:', e));

// ---------------------------------------------------------------------------------------------
// Host state
// ---------------------------------------------------------------------------------------------

const host = {
	rpc,
	init: {},
	config: {},
	commands: new Map(),
	documents: new Map(),
	extensions: new Map(), // id -> { desc, api, activated, activating, exports, context, error }
	active: null, // { uri, selections: [[aLine, aCh, hLine, hCh]] }
	editorCache: null,
	warned: new Set(),
	idCounter: 0,
	emitters: {
		configuration: new EventEmitter(),
		openDocument: new EventEmitter(),
		closeDocument: new EventEmitter(),
		changeDocument: new EventEmitter(),
		saveDocument: new EventEmitter(),
		activeEditor: new EventEmitter(),
		visibleEditors: new EventEmitter(),
		selection: new EventEmitter(),
	},
	featureHandlers: {},
	nextId() { return ++this.idCounter; },
	warnOnce(key, message) { if (!this.warned.has(key)) { this.warned.add(key); log('warning', message); } },
	workspaceFolders() {
		return (this.init.workspaceFolders || []).map((f, index) => ({ uri: Uri.file(f), name: path.basename(f), index }));
	},
	executeCommand(id, args) {
		const local = this.commands.get(id);
		if (local) {
			try { return Promise.resolve(local.callback.apply(local.thisArg, args)); } catch (e) { return Promise.reject(e); }
		}
		return rpc.request('executeCommand', { id, args: args.map(toWire) });
	},
	activeTextEditor() {
		if (!this.active) { return undefined; }
		const doc = this.documents.get(this.active.uri);
		if (!doc) { return undefined; }
		if (this.editorCache && this.editorCache.doc === doc && this.editorCache.sel === this.active.selections) {
			return this.editorCache.editor;
		}
		const editor = makeEditor(doc, this.active.selections);
		this.editorCache = { doc, sel: this.active.selections, editor };
		return editor;
	},
	waitForEditor(uri) {
		return new Promise(resolve => {
			const check = () => { const e = this.activeTextEditor(); if (e && e.document.uri.toString() === uri.toString()) { resolve(e); return true; } return false; };
			if (check()) { return; }
			const d = this.emitters.activeEditor.event(() => { if (check()) { d.dispose(); } });
			setTimeout(() => { d.dispose(); resolve(this.activeTextEditor()); }, 3000);
		});
	},
	extensionApi(id) {
		const e = [...this.extensions.values()].find(x => x.desc.id.toLowerCase() === String(id).toLowerCase());
		if (!e) { return undefined; }
		return {
			id: e.desc.id, extensionUri: Uri.file(e.desc.location), extensionPath: e.desc.location, packageJSON: e.desc.manifest,
			extensionKind: types.ExtensionKind.UI,
			get isActive() { return e.activated; }, get exports() { return e.exports; },
			activate: () => activate(e.desc.id, 'api').then(() => e.exports),
		};
	},
	allExtensionApis() { return [...this.extensions.keys()].map(id => this.extensionApi(id)); },
};

host.toWire = a => toWire(a);
host.whenActivated = () => Promise.all([...host.extensions.values()].map(e => e.activating).filter(Boolean));
features.install(host);

function toWire(a) {
	if (a instanceof Uri) { return { $uri: a.toString(), fsPath: a.fsPath }; }
	if (a instanceof Position) { return { line: a.line, character: a.character }; }
	return a;
}

function makeEditor(doc, selections) {
	const sels = (selections && selections.length ? selections : [[0, 0, 0, 0]]).map(s => new Selection(s[0], s[1], s[2], s[3]));
	const applyEdits = edits => rpc.request('applyEdits', { uri: doc.uri.toString(), fsPath: doc.uri.fsPath, edits });
	return {
		document: doc.document,
		get selection() { return sels[0]; },
		set selection(s) { rpc.notify('setSelections', { uri: doc.uri.toString(), selections: [[s.anchor.line, s.anchor.character, s.active.line, s.active.character]] }); },
		get selections() { return sels; },
		set selections(ss) { rpc.notify('setSelections', { uri: doc.uri.toString(), selections: ss.map(s => [s.anchor.line, s.anchor.character, s.active.line, s.active.character]) }); },
		visibleRanges: [new types.Range(0, 0, doc.lines.length, 0)],
		options: { tabSize: host.config['editor.tabSize'] ?? 4, insertSpaces: host.config['editor.insertSpaces'] ?? true, cursorStyle: 1, lineNumbers: 1 },
		viewColumn: types.ViewColumn.One,
		async edit(callback, _options) {
			const edits = [];
			const builder = {
				replace(loc, text) { const r = loc instanceof Position ? new types.Range(loc, loc) : types.Range.of(loc); edits.push({ range: ser(r), text: String(text) }); },
				insert(pos, text) { edits.push({ range: ser(new types.Range(pos, pos)), text: String(text) }); },
				delete(range) { edits.push({ range: ser(types.Range.of(range)), text: '' }); },
				setEndOfLine() { },
			};
			callback(builder);
			if (!edits.length) { return true; }
			return applyEdits(edits);
		},
		async insertSnippet(snippet, location) {
			const text = typeof snippet === 'string' ? snippet : snippet.value;
			const plain = text.replace(/\$\{\d+:([^}]*)\}/g, '$1').replace(/\$\{\d+\}|\$\d+/g, '').replace(/\\([$}\\])/g, '$1');
			const targets = location ? (Array.isArray(location) ? location : [location]) : sels;
			const edits = targets.map(t => ({ range: ser(t instanceof Position ? new types.Range(t, t) : types.Range.of(t)), text: plain }));
			return applyEdits(edits);
		},
		setDecorations() { },
		revealRange(range) { rpc.notify('revealRange', { uri: doc.uri.toString(), range: ser(types.Range.of(range)) }); },
		show() { }, hide() { },
	};
}
function ser(r) { return [r.start.line, r.start.character, r.end.line, r.end.character]; }

// ---------------------------------------------------------------------------------------------
// `require('vscode')` interception (per-extension API instance, keyed by the requiring file's path)
// ---------------------------------------------------------------------------------------------

/** The extension that owns a module file (longest matching extension folder). */
function ownerOf(file) {
	const f = String(file || '').toLowerCase();
	let owner = null;
	for (const e of host.extensions.values()) {
		const loc = e.desc.location.toLowerCase();
		if (f.startsWith(loc) && (!owner || loc.length > owner.desc.location.length)) { owner = e; }
	}
	owner = owner || [...host.extensions.values()][0];
	if (!owner.api) { owner.api = createApi(host, owner.desc); }
	return owner;
}

const originalLoad = Module._load;
Module._load = function (request, parent, isMain) {
	if (request === 'vscode') {
		return ownerOf(parent && parent.filename).api;
	}
	return originalLoad.apply(this, arguments);
};

// ESM extensions (`"type": "module"`, `import ... from 'vscode'`): `NodeModuleRequireInterceptor` in
// reference/vscode/src/vs/workbench/api/node/extHostExtensionService.ts resolves `vscode` to a data: URL
// module whose named exports read the importing extension's API instance (`module.registerHooks`, Node >= 22.15).
globalThis.__sabicodeVscodeImport = id => host.extensions.get(id).api;
if (typeof Module.registerHooks === 'function') {
	const dataUrls = new Map();
	Module.registerHooks({
		resolve(specifier, context, nextResolve) {
			if (specifier !== 'vscode' || !context.parentURL) {
				return nextResolve(specifier, context);
			}
			let file = context.parentURL;
			try { file = require('url').fileURLToPath(context.parentURL); } catch { /* not a file URL */ }
			const owner = ownerOf(file);
			let url = dataUrls.get(owner.desc.id);
			if (!url) {
				const names = Object.keys(owner.api).filter(n => /^[A-Za-z_$][\w$]*$/.test(n) && n !== 'default');
				const src = `const _vscodeInstance = globalThis.__sabicodeVscodeImport(${JSON.stringify(owner.desc.id)});\nexport default _vscodeInstance;\n`
					+ names.map(n => `export const ${n} = _vscodeInstance[${JSON.stringify(n)}];`).join('\n');
				url = 'data:text/javascript;base64,' + Buffer.from(src).toString('base64');
				dataUrls.set(owner.desc.id, url);
			}
			return { url, shortCircuit: true };
		},
	});
}

// ---------------------------------------------------------------------------------------------
// Activation (`AbstractExtHostExtensionService._activateByEvent` / `_doActivateExtension`)
// ---------------------------------------------------------------------------------------------

// Which extensions to activate for an event (`*`, `onCommand:`, `onLanguage:`, `onView:`, `workspaceContains:`)
// is decided by the workbench (`sabicode_exthost::ActivationPlan`); the host only runs `activate`.
async function activate(id, reason) {
	const e = host.extensions.get(id);
	if (!e) { return; }
	if (e.activated) { return e.exports; }
	if (e.activating) { return e.activating; }
	e.activating = (async () => {
		const start = Date.now();
		try {
			// Dependencies first (`extensionDependencies`).
			for (const dep of e.desc.manifest.extensionDependencies || []) {
				const d = [...host.extensions.keys()].find(k => k.toLowerCase() === dep.toLowerCase());
				if (d) { await activate(d, `dependency of ${id}`); }
			}
			if (!e.api) { e.api = createApi(host, e.desc); }
			const main = e.desc.manifest.main;
			if (!main) { e.activated = true; return; }
			let entry = path.join(e.desc.location, main);
			if (!fs.existsSync(entry) && fs.existsSync(entry + '.js')) { entry += '.js'; }
			// `_loadESMModule` vs `_loadCommonJSModule`.
			const isEsm = e.desc.manifest.type === 'module' || entry.endsWith('.mjs');
			const mod = isEsm ? await import(require('url').pathToFileURL(entry).href) : require(entry);
			e.context = createContext(e);
			if (typeof mod.activate === 'function') {
				e.exports = await mod.activate.call(globalThis, e.context);
			}
			e.module = mod;
			e.activated = true;
			rpc.notify('activated', { id, reason, ms: Date.now() - start });
		} catch (err) {
			e.error = err;
			e.activated = true;
			log('error', `Activating extension '${id}' failed:`, err);
			rpc.notify('activated', { id, reason, error: String(err && err.message || err) });
		} finally {
			e.activating = undefined;
		}
		return e.exports;
	})();
	return e.activating;
}

function createContext(e) {
	const storageRoot = host.init.storageDir;
	const globalStorage = path.join(storageRoot, 'globalStorage', e.desc.id.toLowerCase());
	const workspaceStorage = path.join(storageRoot, 'workspaceStorage', host.init.workspaceId || 'empty', e.desc.id.toLowerCase());
	const logDir = path.join(storageRoot, 'logs', e.desc.id.toLowerCase());
	const secretsFile = path.join(globalStorage, 'secrets.json');
	const secrets = new FileMemento(secretsFile);
	const secretEmitter = new EventEmitter();
	const extension = host.extensionApi(e.desc.id);
	return {
		subscriptions: [],
		globalState: new FileMemento(path.join(globalStorage, 'state.json')),
		workspaceState: new FileMemento(path.join(workspaceStorage, 'state.json')),
		secrets: {
			get: async k => secrets.get(k),
			store: async (k, v) => { await secrets.update(k, v); secretEmitter.fire({ key: k }); },
			delete: async k => { await secrets.update(k, undefined); secretEmitter.fire({ key: k }); },
			keys: async () => secrets.keys(),
			onDidChange: secretEmitter.event,
		},
		extensionUri: Uri.file(e.desc.location),
		extensionPath: e.desc.location,
		asAbsolutePath: rel => path.join(e.desc.location, rel),
		storageUri: Uri.file(workspaceStorage),
		storagePath: workspaceStorage,
		globalStorageUri: Uri.file(globalStorage),
		globalStoragePath: globalStorage,
		logUri: Uri.file(logDir),
		logPath: logDir,
		extensionMode: types.ExtensionMode.Production,
		extension,
		environmentVariableCollection: { persistent: true, replace() { }, append() { }, prepend() { }, get() { }, forEach() { }, delete() { }, clear() { }, getScoped() { return this; } },
		languageModelAccessInformation: { onDidChange: types.noneEvent, canSendRequest: () => undefined },
	};
}

async function deactivateAll() {
	for (const e of host.extensions.values()) {
		try {
			if (e.module && typeof e.module.deactivate === 'function') { await e.module.deactivate(); }
			for (const d of e.context?.subscriptions || []) { try { d.dispose(); } catch { /* ignore */ } }
		} catch (err) { log('error', `Deactivating '${e.desc.id}' failed:`, err); }
	}
}

// ---------------------------------------------------------------------------------------------
// Messages from the workbench
// ---------------------------------------------------------------------------------------------

const handlers = {
	async initialize(p) {
		host.init = p;
		host.config = p.configuration || {};
		for (const desc of p.extensions || []) {
			host.extensions.set(desc.id, { desc, activated: false });
		}
		return { pid: process.pid };
	},
	activate(p) { return Promise.all((p.ids || []).map(id => activate(id, p.reason || 'workbench'))).then(() => null); },
	async executeCommand(p) {
		await host.whenActivated();
		if (!host.commands.has(p.id)) { throw new Error(`command '${p.id}' not found`); }
		const r = await host.executeCommand(p.id, p.args || []);
		return r === undefined ? null : toWire(r);
	},
	configurationChanged(p) {
		const before = host.config;
		host.config = p.configuration || {};
		const changed = new Set([...Object.keys(before), ...Object.keys(host.config)].filter(k => JSON.stringify(before[k]) !== JSON.stringify(host.config[k])));
		if (!changed.size) { return; }
		host.emitters.configuration.fire({
			affectsConfiguration(section) {
				for (const k of changed) { if (k === section || k.startsWith(section + '.') || section.startsWith(k + '.')) { return true; } }
				return false;
			},
		});
	},
	documentOpened(p) {
		const uri = Uri.file(p.fsPath);
		const key = uri.toString();
		const existing = host.documents.get(key);
		if (existing) { return handlers.documentChanged(p); }
		const d = new DocumentData(host, uri, p.languageId, p.version, p.text);
		host.documents.set(key, d);
		host.emitters.openDocument.fire(d.document);
	},
	documentChanged(p) {
		const uri = Uri.file(p.fsPath);
		const d = host.documents.get(uri.toString());
		if (!d) { return handlers.documentOpened(p); }
		const oldLast = d.lines.length - 1;
		const oldRange = new types.Range(0, 0, oldLast, d.lines[oldLast].length);
		const oldLength = d.text.length;
		const dirtyOnly = d.text === p.text;
		d.setText(p.text);
		d.version = p.version;
		d.isDirty = !!p.isDirty;
		host.editorCache = null;
		const contentChanges = dirtyOnly ? [] : [{ range: oldRange, rangeOffset: 0, rangeLength: oldLength, text: p.text }];
		host.emitters.changeDocument.fire({ document: d.document, contentChanges, reason: undefined });
	},
	documentSaved(p) {
		const d = host.documents.get(Uri.file(p.fsPath).toString());
		if (d) { d.isDirty = false; host.emitters.saveDocument.fire(d.document); }
	},
	documentClosed(p) {
		const key = Uri.file(p.fsPath).toString();
		const d = host.documents.get(key);
		if (d) { d.isClosed = true; host.documents.delete(key); host.emitters.closeDocument.fire(d.document); }
	},
	activeEditorChanged(p) {
		const prevUri = host.active?.uri;
		host.active = p.fsPath ? { uri: Uri.file(p.fsPath).toString(), selections: p.selections } : null;
		host.editorCache = null;
		const editor = host.activeTextEditor();
		if (prevUri !== host.active?.uri) {
			host.emitters.activeEditor.fire(editor);
			host.emitters.visibleEditors.fire(editor ? [editor] : []);
		} else if (editor) {
			host.emitters.selection.fire({ textEditor: editor, selections: editor.selections, kind: undefined });
		}
	},
	terminalClosed(p) { host.onTerminalClosed && host.onTerminalClosed(p.id); },
	async shutdown() { await deactivateAll(); setTimeout(() => process.exit(0), 50); },
};

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', async line => {
	if (!line.trim()) { return; }
	let msg;
	try { msg = JSON.parse(line); } catch { log('error', 'Bad message from workbench:', line); return; }
	if (msg.kind === 'res') {
		const p = pending.get(msg.id);
		if (p) { pending.delete(msg.id); if (msg.error) { p.reject(new Error(msg.error)); } else { p.resolve(msg.result); } }
		return;
	}
	const h = handlers[msg.method] || host.featureHandlers[msg.method];
	if (!h) {
		if (msg.kind === 'req') { send({ kind: 'res', id: msg.id, error: `unknown method ${msg.method}` }); }
		return;
	}
	try {
		const result = await h(msg.params || {});
		if (msg.kind === 'req') { send({ kind: 'res', id: msg.id, result: result === undefined ? null : result }); }
	} catch (err) {
		if (msg.kind === 'req') { send({ kind: 'res', id: msg.id, error: String(err && err.message || err) }); } else { log('error', err); }
	}
});
rl.on('close', () => { deactivateAll().finally(() => process.exit(0)); });
// The workbench is gone (crashed / killed) but other processes can keep our stdin pipe open: exit
// when stdout breaks or the parent process no longer exists.
process.stdout.on('error', () => process.exit(0));
const parentPid = process.ppid;
setInterval(() => { try { process.kill(parentPid, 0); } catch { process.exit(0); } }, 2000).unref();
