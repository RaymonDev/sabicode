// API value types of the `vscode` module, ported from
// reference/vscode/src/vs/workbench/api/common/extHostTypes.ts and extHostTypes/*.ts,
// reference/vscode/src/vs/base/common/{uri,event,lifecycle,cancellation}.ts.
'use strict';

const path = require('path');

// ---------------------------------------------------------------------------------------------
// Disposable / Event / EventEmitter / Cancellation
// ---------------------------------------------------------------------------------------------

class Disposable {
	static from(...disposables) {
		return new Disposable(() => {
			for (const d of disposables) {
				try { d && typeof d.dispose === 'function' && d.dispose(); } catch { /* ignore */ }
			}
		});
	}
	constructor(callOnDispose) { this._callOnDispose = callOnDispose; }
	dispose() {
		if (typeof this._callOnDispose === 'function') {
			const f = this._callOnDispose;
			this._callOnDispose = undefined;
			f();
		}
	}
}

class EventEmitter {
	constructor() { this._listeners = new Set(); this._disposed = false; }
	get event() {
		if (!this._event) {
			this._event = (listener, thisArgs, disposables) => {
				const entry = { listener, thisArgs };
				this._listeners.add(entry);
				const d = new Disposable(() => this._listeners.delete(entry));
				if (Array.isArray(disposables)) { disposables.push(d); }
				return d;
			};
		}
		return this._event;
	}
	fire(data) {
		if (this._disposed) { return; }
		for (const { listener, thisArgs } of [...this._listeners]) {
			try { listener.call(thisArgs, data); } catch (e) { console.error(e); }
		}
	}
	dispose() { this._listeners.clear(); this._disposed = true; }
}

const noneEvent = () => new Disposable(() => { });

class CancellationTokenSource {
	constructor() {
		this._emitter = new EventEmitter();
		this.token = { isCancellationRequested: false, onCancellationRequested: this._emitter.event };
	}
	cancel() {
		if (!this.token.isCancellationRequested) {
			this.token.isCancellationRequested = true;
			this._emitter.fire(undefined);
		}
	}
	dispose() { this._emitter.dispose(); }
}

class CancellationError extends Error {
	constructor() { super('Canceled'); this.name = 'Canceled'; }
}

// ---------------------------------------------------------------------------------------------
// Uri (`vs/base/common/uri.ts`, simplified: file / untitled / http(s) and generic `scheme:` URIs)
// ---------------------------------------------------------------------------------------------

const isWindows = process.platform === 'win32';
const URI_REGEX = /^(([^:/?#]+?):)?(\/\/([^/?#]*))?([^?#]*)(\?([^#]*))?(#(.*))?/;

function encodeUriComponentFast(s, isPath) {
	return encodeURIComponent(s).replace(/[!'()*]/g, c => '%' + c.charCodeAt(0).toString(16).toUpperCase())
		.replace(isPath ? /%2F/g : /$^/, '/').replace(isPath ? /%3A/g : /$^/, ':');
}

class Uri {
	static parse(value, _strict) {
		const m = URI_REGEX.exec(value || '');
		if (!m) { return new Uri('', '', '', '', ''); }
		const dec = s => { try { return decodeURIComponent(s); } catch { return s; } };
		return new Uri(m[2] || 'file', dec(m[4] || ''), dec(m[5] || ''), dec(m[7] || ''), dec(m[9] || ''));
	}
	static file(fsPath) {
		let authority = '';
		let p = fsPath;
		if (isWindows) { p = p.replace(/\\/g, '/'); }
		if (p[0] === '/' && p[1] === '/') {
			const idx = p.indexOf('/', 2);
			if (idx === -1) { authority = p.substring(2); p = '/'; } else { authority = p.substring(2, idx); p = p.substring(idx) || '/'; }
		}
		if (p.length > 0 && p[0] !== '/') { p = '/' + p; }
		return new Uri('file', authority, p, '', '');
	}
	static joinPath(uri, ...segments) {
		return uri.with({ path: path.posix.join(uri.path || '/', ...segments) });
	}
	static from(c) { return new Uri(c.scheme, c.authority || '', c.path || '', c.query || '', c.fragment || ''); }
	static isUri(thing) { return thing instanceof Uri || (thing && typeof thing.scheme === 'string' && typeof thing.fsPath === 'string'); }
	static revive(data) { return data ? (data instanceof Uri ? data : Uri.from(data)) : data; }

	constructor(scheme, authority, p, query, fragment) {
		if (typeof scheme === 'object') { ({ scheme, authority, path: p, query, fragment } = scheme); }
		this.scheme = scheme || 'file';
		this.authority = authority || '';
		this.path = p || '';
		this.query = query || '';
		this.fragment = fragment || '';
	}
	get fsPath() {
		// `uriToFsPath`
		let value;
		if (this.authority && this.path.length > 1 && this.scheme === 'file') {
			value = `//${this.authority}${this.path}`;
		} else if (this.path.charCodeAt(0) === 47 && /^\/[a-zA-Z]:/.test(this.path)) {
			value = this.path[1].toLowerCase() + this.path.substr(2);
		} else {
			value = this.path;
		}
		return isWindows ? value.replace(/\//g, '\\') : value;
	}
	with(change) {
		return new Uri(
			change.scheme === undefined ? this.scheme : change.scheme,
			change.authority === undefined ? this.authority : change.authority,
			change.path === undefined ? this.path : change.path,
			change.query === undefined ? this.query : change.query,
			change.fragment === undefined ? this.fragment : change.fragment);
	}
	toString(skipEncoding) {
		let res = this.scheme + ':';
		if (this.authority || this.scheme === 'file') { res += '//'; }
		if (this.authority) { res += skipEncoding ? this.authority : encodeUriComponentFast(this.authority, false); }
		if (this.path) {
			let p = this.path;
			// Lower-case the drive letter like VS Code (`file:///c%3A/...`).
			if (/^\/[A-Za-z]:/.test(p)) { p = '/' + p[1].toLowerCase() + p.substr(2); }
			res += skipEncoding ? p : encodeUriComponentFast(p, true);
		}
		if (this.query) { res += '?' + (skipEncoding ? this.query : encodeUriComponentFast(this.query, false)); }
		if (this.fragment) { res += '#' + (skipEncoding ? this.fragment : encodeUriComponentFast(this.fragment, false)); }
		return res;
	}
	toJSON() { return { $mid: 1, scheme: this.scheme, authority: this.authority, path: this.path, query: this.query, fragment: this.fragment, fsPath: this.fsPath, external: this.toString() }; }
}

// ---------------------------------------------------------------------------------------------
// Position / Range / Selection / TextEdit / WorkspaceEdit (`extHostTypes/*.ts`)
// ---------------------------------------------------------------------------------------------

class Position {
	static Min(...ps) { return ps.reduce((a, b) => (b.isBefore(a) ? b : a)); }
	static Max(...ps) { return ps.reduce((a, b) => (b.isAfter(a) ? b : a)); }
	static isPosition(o) { return o instanceof Position || (o && typeof o.line === 'number' && typeof o.character === 'number'); }
	static of(o) { return o instanceof Position ? o : new Position(o.line, o.character); }
	constructor(line, character) {
		if (line < 0) { throw new Error('Illegal argument: line must be non-negative'); }
		if (character < 0) { throw new Error('Illegal argument: character must be non-negative'); }
		this._line = line; this._character = character;
	}
	get line() { return this._line; }
	get character() { return this._character; }
	isBefore(o) { return this._line < o.line || (this._line === o.line && this._character < o.character); }
	isBeforeOrEqual(o) { return this._line < o.line || (this._line === o.line && this._character <= o.character); }
	isAfter(o) { return !this.isBeforeOrEqual(o); }
	isAfterOrEqual(o) { return !this.isBefore(o); }
	isEqual(o) { return this._line === o.line && this._character === o.character; }
	compareTo(o) { return this._line < o.line ? -1 : this._line > o.line ? 1 : this._character < o.character ? -1 : this._character > o.character ? 1 : 0; }
	translate(a = 0, b = 0) {
		if (typeof a === 'object') { b = a.characterDelta || 0; a = a.lineDelta || 0; }
		return (a === 0 && b === 0) ? this : new Position(this._line + a, this._character + b);
	}
	with(a = this._line, b = this._character) {
		if (typeof a === 'object') { b = a.character === undefined ? this._character : a.character; a = a.line === undefined ? this._line : a.line; }
		return (a === this._line && b === this._character) ? this : new Position(a, b);
	}
	toJSON() { return { line: this._line, character: this._character }; }
}

class Range {
	static isRange(t) { return t instanceof Range || (t && Position.isPosition(t.start) && Position.isPosition(t.end)); }
	static of(o) { return o instanceof Range ? o : new Range(o.start, o.end); }
	constructor(a, b, c, d) {
		let start, end;
		if (typeof a === 'number') { start = new Position(a, b); end = new Position(c, d); } else { start = Position.of(a); end = Position.of(b); }
		if (start.isAfter(end)) { [start, end] = [end, start]; }
		this._start = start; this._end = end;
	}
	get start() { return this._start; }
	get end() { return this._end; }
	contains(x) {
		if (Range.isRange(x)) { return this.contains(x.start) && this.contains(x.end); }
		return !Position.of(x).isBefore(this._start) && !this._end.isBefore(x);
	}
	isEqual(o) { return this._start.isEqual(o.start) && this._end.isEqual(o.end); }
	intersection(o) {
		const start = Position.Max(o.start, this._start);
		const end = Position.Min(o.end, this._end);
		return start.isAfter(end) ? undefined : new Range(start, end);
	}
	union(o) { return new Range(Position.Min(o.start, this._start), Position.Max(o.end, this._end)); }
	get isEmpty() { return this._start.isEqual(this._end); }
	get isSingleLine() { return this._start.line === this._end.line; }
	with(a = this._start, b = this._end) {
		if (a && !Position.isPosition(a) && typeof a === 'object') { b = a.end || this._end; a = a.start || this._start; }
		return (a.isEqual(this._start) && b.isEqual(this._end)) ? this : new Range(a, b);
	}
	toJSON() { return [this._start, this._end]; }
}

class Selection extends Range {
	static isSelection(t) { return t instanceof Selection; }
	constructor(a, b, c, d) {
		let anchor, active;
		if (typeof a === 'number') { anchor = new Position(a, b); active = new Position(c, d); } else { anchor = Position.of(a); active = Position.of(b); }
		super(anchor, active);
		this._anchor = anchor; this._active = active;
	}
	get anchor() { return this._anchor; }
	get active() { return this._active; }
	get isReversed() { return this._anchor === this._end; }
	toJSON() { return { start: this.start, end: this.end, active: this.active, anchor: this.anchor }; }
}

const EndOfLine = { LF: 1, CRLF: 2 };

class TextEdit {
	static isTextEdit(t) { return t instanceof TextEdit; }
	static replace(range, newText) { return new TextEdit(range, newText); }
	static insert(position, newText) { return new TextEdit(new Range(position, position), newText); }
	static delete(range) { return new TextEdit(range, ''); }
	static setEndOfLine(eol) { const e = new TextEdit(new Range(0, 0, 0, 0), ''); e.newEol = eol; return e; }
	constructor(range, newText) { this.range = range; this.newText = newText || ''; }
	toJSON() { return { range: this.range, newText: this.newText, newEol: this.newEol }; }
}

class WorkspaceEdit {
	constructor() { this._edits = []; }
	replace(uri, range, newText) { this._edits.push({ uri, range, newText }); }
	insert(uri, position, newText) { this.replace(uri, new Range(position, position), newText); }
	delete(uri, range) { this.replace(uri, range, ''); }
	set(uri, edits) {
		this._edits = this._edits.filter(e => e.uri.toString() !== uri.toString());
		for (const e of edits || []) { const te = Array.isArray(e) ? e[0] : e; this.replace(uri, te.range, te.newText); }
	}
	has(uri) { return this._edits.some(e => e.uri.toString() === uri.toString()); }
	get(uri) { return this._edits.filter(e => e.uri.toString() === uri.toString()).map(e => new TextEdit(e.range, e.newText)); }
	entries() {
		const map = new Map();
		for (const e of this._edits) {
			const k = e.uri.toString();
			if (!map.has(k)) { map.set(k, [e.uri, []]); }
			map.get(k)[1].push(new TextEdit(e.range, e.newText));
		}
		return [...map.values()];
	}
	get size() { return this.entries().length; }
	createFile() { } renameFile() { } deleteFile() { }
}

// ---------------------------------------------------------------------------------------------
// Misc classes and enums used by most extensions
// ---------------------------------------------------------------------------------------------

class ThemeColor { constructor(id) { this.id = id; } }
class ThemeIcon {
	constructor(id, color) { this.id = id; this.color = color; }
}
ThemeIcon.File = new ThemeIcon('file');
ThemeIcon.Folder = new ThemeIcon('folder');

class MarkdownString {
	constructor(value = '', supportThemeIcons = false) { this.value = value; this.supportThemeIcons = supportThemeIcons; this.isTrusted = false; }
	appendText(v) { this.value += v.replace(/[\\`*_{}[\]()#+\-.!]/g, '\\$&'); return this; }
	appendMarkdown(v) { this.value += v; return this; }
	appendCodeblock(code, lang = '') { this.value += '\n```' + lang + '\n' + code + '\n```\n'; return this; }
}

class SnippetString {
	constructor(value = '') { this.value = value; this._tabstop = 1; }
	appendText(s) { this.value += s.replace(/\$|}|\\/g, '\\$&'); return this; }
	appendTabstop(n = this._tabstop++) { this.value += '$' + n; return this; }
	appendPlaceholder(v, n = this._tabstop++) { this.value += '${' + n + ':' + (typeof v === 'string' ? v : '') + '}'; return this; }
	appendVariable(name, def) { this.value += '${' + name + (def ? ':' + def : '') + '}'; return this; }
}

class Diagnostic {
	constructor(range, message, severity = 0) { this.range = range; this.message = message; this.severity = severity; }
}
class DiagnosticRelatedInformation { constructor(location, message) { this.location = location; this.message = message; } }
class Location { constructor(uri, rangeOrPosition) { this.uri = uri; this.range = Position.isPosition(rangeOrPosition) ? new Range(rangeOrPosition, rangeOrPosition) : rangeOrPosition; } }
class CompletionItem { constructor(label, kind) { this.label = label; this.kind = kind; } }
class CompletionList { constructor(items = [], isIncomplete = false) { this.items = items; this.isIncomplete = isIncomplete; } }
class Hover { constructor(contents, range) { this.contents = Array.isArray(contents) ? contents : [contents]; this.range = range; } }
class CodeAction { constructor(title, kind) { this.title = title; this.kind = kind; } }
class SignatureHelp { constructor() { this.signatures = []; this.activeSignature = 0; this.activeParameter = 0; } }
class SignatureInformation { constructor(label, documentation) { this.label = label; this.documentation = documentation; this.parameters = []; } }
class ParameterInformation { constructor(label, documentation) { this.label = label; this.documentation = documentation; } }
class InlayHint { constructor(position, label, kind) { this.position = position; this.label = label; this.kind = kind; } }
class InlayHintLabelPart { constructor(value) { this.value = value; } }
class CodeLens { constructor(range, command) { this.range = range; this.command = command; } get isResolved() { return !!this.command; } }
class DocumentHighlight { constructor(range, kind = 0) { this.range = range; this.kind = kind; } }
class DocumentSymbol { constructor(name, detail, kind, range, selectionRange) { Object.assign(this, { name, detail, kind, range, selectionRange, children: [] }); } }
class SymbolInformation {
	constructor(name, kind, a, b, c) {
		this.name = name; this.kind = kind;
		if (a instanceof Location) { this.location = a; this.containerName = b; } else { this.containerName = a; this.location = new Location(c, b); }
	}
}
class SemanticTokensLegend { constructor(tokenTypes, tokenModifiers = []) { this.tokenTypes = tokenTypes; this.tokenModifiers = tokenModifiers; } }
class SemanticTokens { constructor(data, resultId) { this.data = data; this.resultId = resultId; } }
/** `SemanticTokensBuilder`: absolute tokens -> the relative 5-integer encoding. */
class SemanticTokensBuilder {
	constructor(legend) { this._legend = legend; this._tokens = []; }
	push(a, b, c, d, e) {
		if (typeof a === 'number') { this._tokens.push([a, b, c, d, e || 0]); return; }
		const types = this._legend ? this._legend.tokenTypes : [];
		const mods = this._legend ? this._legend.tokenModifiers : [];
		const t = types.indexOf(b);
		if (t < 0) { return; }
		let m = 0;
		for (const x of c || []) { const i = mods.indexOf(x); if (i >= 0) { m |= 1 << i; } }
		this._tokens.push([a.start.line, a.start.character, a.end.character - a.start.character, t, m]);
	}
	build(resultId) {
		const sorted = this._tokens.slice().sort((x, y) => x[0] - y[0] || x[1] - y[1]);
		const data = []; let pl = 0, pc = 0;
		for (const [l, c, len, t, m] of sorted) { data.push(l - pl, l === pl ? c - pc : c, len, t, m); pl = l; pc = c; }
		return new SemanticTokens(new Uint32Array(data), resultId);
	}
}
class FoldingRange { constructor(start, end, kind) { this.start = start; this.end = end; this.kind = kind; } }
class SelectionRange { constructor(range, parent) { this.range = range; this.parent = parent; } }
class LinkedEditingRanges { constructor(ranges, wordPattern) { this.ranges = ranges; this.wordPattern = wordPattern; } }
class InlineCompletionItem { constructor(insertText, range, command) { this.insertText = insertText; this.range = range; this.command = command; } }
class InlineCompletionList { constructor(items) { this.items = items; } }
class CallHierarchyItem { constructor(kind, name, detail, uri, range, selectionRange) { Object.assign(this, { kind, name, detail, uri, range, selectionRange }); } }
class CallHierarchyIncomingCall { constructor(from, fromRanges) { this.from = from; this.fromRanges = fromRanges; } }
class CallHierarchyOutgoingCall { constructor(to, fromRanges) { this.to = to; this.fromRanges = fromRanges; } }
class TypeHierarchyItem { constructor(kind, name, detail, uri, range, selectionRange) { Object.assign(this, { kind, name, detail, uri, range, selectionRange }); } }
class CodeActionKind {
	constructor(value) { this.value = value; }
	append(part) { return new CodeActionKind(this.value ? this.value + '.' + part : part); }
	contains(other) { return this.value === other.value || other.value.startsWith(this.value + '.'); }
	intersects(other) { return this.contains(other) || other.contains(this); }
}
for (const [k, v] of Object.entries({ Empty: '', QuickFix: 'quickfix', Refactor: 'refactor', RefactorExtract: 'refactor.extract', RefactorInline: 'refactor.inline', RefactorRewrite: 'refactor.rewrite', Source: 'source', SourceOrganizeImports: 'source.organizeImports', SourceFixAll: 'source.fixAll', Notebook: 'notebook' })) {
	CodeActionKind[k] = new CodeActionKind(v);
}
class TreeItem { constructor(labelOrUri, collapsibleState = 0) { if (typeof labelOrUri === 'string' || (labelOrUri && labelOrUri.label)) { this.label = labelOrUri; } else { this.resourceUri = labelOrUri; } this.collapsibleState = collapsibleState; } }
class RelativePattern {
	constructor(base, pattern) { this.baseUri = typeof base === 'string' ? Uri.file(base) : (base.uri || base); this.base = this.baseUri.fsPath; this.pattern = pattern; }
}
class TabInputText { constructor(uri) { this.uri = uri; } }

const enums = {
	StatusBarAlignment: { Left: 1, Right: 2 },
	DiagnosticSeverity: { Error: 0, Warning: 1, Information: 2, Hint: 3 },
	DiagnosticTag: { Unnecessary: 1, Deprecated: 2 },
	ConfigurationTarget: { Global: 1, Workspace: 2, WorkspaceFolder: 3 },
	ViewColumn: { Active: -1, Beside: -2, One: 1, Two: 2, Three: 3 },
	EndOfLine,
	TextEditorRevealType: { Default: 0, InCenter: 1, InCenterIfOutsideViewport: 2, AtTop: 3 },
	TextEditorCursorStyle: { Line: 1, Block: 2, Underline: 3, LineThin: 4, BlockOutline: 5, UnderlineThin: 6 },
	TextEditorLineNumbersStyle: { Off: 0, On: 1, Relative: 2 },
	TextEditorSelectionChangeKind: { Keyboard: 1, Mouse: 2, Command: 3 },
	TextDocumentChangeReason: { Undo: 1, Redo: 2 },
	TextDocumentSaveReason: { Manual: 1, AfterDelay: 2, FocusOut: 3 },
	OverviewRulerLane: { Left: 1, Center: 2, Right: 4, Full: 7 },
	DecorationRangeBehavior: { OpenOpen: 0, ClosedClosed: 1, OpenClosed: 2, ClosedOpen: 3 },
	ProgressLocation: { SourceControl: 1, Window: 10, Notification: 15 },
	CompletionItemKind: { Text: 0, Method: 1, Function: 2, Constructor: 3, Field: 4, Variable: 5, Class: 6, Interface: 7, Module: 8, Property: 9, Unit: 10, Value: 11, Enum: 12, Keyword: 13, Snippet: 14, Color: 15, File: 16, Reference: 17, Folder: 18, EnumMember: 19, Constant: 20, Struct: 21, Event: 22, Operator: 23, TypeParameter: 24, User: 25, Issue: 26 },
	CompletionItemTag: { Deprecated: 1 },
	CompletionTriggerKind: { Invoke: 0, TriggerCharacter: 1, TriggerForIncompleteCompletions: 2 },
	SymbolKind: { File: 0, Module: 1, Namespace: 2, Package: 3, Class: 4, Method: 5, Property: 6, Field: 7, Constructor: 8, Enum: 9, Interface: 10, Function: 11, Variable: 12, Constant: 13, String: 14, Number: 15, Boolean: 16, Array: 17, Object: 18, Key: 19, Null: 20, EnumMember: 21, Struct: 22, Event: 23, Operator: 24, TypeParameter: 25 },
	TreeItemCollapsibleState: { None: 0, Collapsed: 1, Expanded: 2 },
	ExtensionMode: { Production: 1, Development: 2, Test: 3 },
	ExtensionKind: { UI: 1, Workspace: 2 },
	FileType: { Unknown: 0, File: 1, Directory: 2, SymbolicLink: 64 },
	FilePermission: { Readonly: 1 },
	ColorThemeKind: { Light: 1, Dark: 2, HighContrast: 3, HighContrastLight: 4 },
	UIKind: { Desktop: 1, Web: 2 },
	LogLevel: { Off: 0, Trace: 1, Debug: 2, Info: 3, Warning: 4, Error: 5 },
	QuickPickItemKind: { Separator: -1, Default: 0 },
	InputBoxValidationSeverity: { Info: 1, Warning: 2, Error: 3 },
	TaskRevealKind: { Always: 1, Silent: 2, Never: 3 },
	TaskPanelKind: { Shared: 1, Dedicated: 2, New: 3 },
	FoldingRangeKind: { Comment: 1, Imports: 2, Region: 3 },
	IndentAction: { None: 0, Indent: 1, IndentOutdent: 2, Outdent: 3 },
	SignatureHelpTriggerKind: { Invoke: 1, TriggerCharacter: 2, ContentChange: 3 },
	DocumentHighlightKind: { Text: 0, Read: 1, Write: 2 },
	InlayHintKind: { Type: 1, Parameter: 2 },
	CodeActionTriggerKind: { Invoke: 1, Automatic: 2 },
	TerminalLocation: { Panel: 1, Editor: 2 },
	EnvironmentVariableMutatorType: { Replace: 1, Append: 2, Prepend: 3 },
};

module.exports = {
	Disposable, EventEmitter, noneEvent, CancellationTokenSource, CancellationError, Uri,
	Position, Range, Selection, TextEdit, WorkspaceEdit, ThemeColor, ThemeIcon, MarkdownString, SnippetString,
	Diagnostic, DiagnosticRelatedInformation, Location, CompletionItem, CompletionList, Hover, CodeAction, CodeActionKind,
	SemanticTokensLegend, SemanticTokens, SemanticTokensBuilder, FoldingRange, SelectionRange, LinkedEditingRanges,
	InlineCompletionItem, InlineCompletionList, CallHierarchyItem, CallHierarchyIncomingCall, CallHierarchyOutgoingCall, TypeHierarchyItem,
	SignatureHelp, SignatureInformation, ParameterInformation, InlayHint, InlayHintLabelPart, CodeLens, DocumentHighlight, DocumentSymbol, SymbolInformation,
	TreeItem, RelativePattern, TabInputText,
	...enums,
};
