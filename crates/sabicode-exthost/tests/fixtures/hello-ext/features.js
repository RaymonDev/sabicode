// Test fixture: language features, tree view, terminal and SCM.
const vscode = require('vscode');

function activateFeatures(context) {
	context.subscriptions.push(
		vscode.languages.registerCompletionItemProvider('plaintext', {
			provideCompletionItems(doc, pos) {
				const item = new vscode.CompletionItem('helloWorld', vscode.CompletionItemKind.Function);
				item.insertText = new vscode.SnippetString('hello(${1:x})');
				item.detail = 'from hello-ext';
				return [item];
			},
		}, '.'),
		vscode.languages.registerHoverProvider({ language: 'plaintext' }, {
			provideHover(doc, pos) {
				const word = doc.getText(doc.getWordRangeAtPosition(pos));
				return new vscode.Hover(new vscode.MarkdownString(`**${word}** says hello`));
			},
		}),
		vscode.languages.registerDocumentFormattingEditProvider({ pattern: '**/*.txt' }, {
			provideDocumentFormattingEdits(doc) {
				const edits = [];
				for (let i = 0; i < doc.lineCount; i++) {
					const line = doc.lineAt(i);
					const trimmed = line.text.replace(/\s+$/, '');
					if (trimmed !== line.text) { edits.push(vscode.TextEdit.delete(new vscode.Range(i, trimmed.length, i, line.text.length))); }
				}
				return edits;
			},
		}),
	);

	const tree = {
		getChildren(el) { return el ? ['child-1'] : ['root-a', 'root-b']; },
		getTreeItem(el) {
			const item = new vscode.TreeItem(el, el === 'root-a' ? vscode.TreeItemCollapsibleState.Collapsed : vscode.TreeItemCollapsibleState.None);
			item.iconPath = new vscode.ThemeIcon('symbol-event');
			item.command = { command: 'hello.say', title: 'Say' };
			return item;
		},
	};
	context.subscriptions.push(vscode.window.createTreeView('helloTree', { treeDataProvider: tree }));
	context.subscriptions.push(vscode.window.registerTreeDataProvider('helloTree2', tree));

	context.subscriptions.push(vscode.commands.registerCommand('hello.term', () => {
		const t = vscode.window.createTerminal({ name: 'Hello Term' });
		t.sendText('echo hi');
		t.show();
		return t.name;
	}));

	const scm = vscode.scm.createSourceControl('hello', 'Hello SCM');
	const group = scm.createResourceGroup('changes', 'Changes');
	group.resourceStates = [{ resourceUri: vscode.Uri.file(__filename), decorations: { tooltip: 'Modified' } }];
	context.subscriptions.push(scm);
}

module.exports = { activateFeatures };
