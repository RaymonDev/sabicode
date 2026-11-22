// Test fixture: exercises the Tier 1 API surface of the SabiCode extension host.
const vscode = require('vscode');

function activate(context) {
	require('./features').activateFeatures(context);
	const greeting = vscode.workspace.getConfiguration('hello').get('greeting', 'Hi');
	const out = vscode.window.createOutputChannel('Hello');
	out.appendLine(`activated with greeting ${greeting}`);
	console.log('console output must not corrupt the protocol');

	const item = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
	item.text = '$(smiley) Hello';
	item.command = 'hello.say';
	item.show();

	context.subscriptions.push(
		item,
		vscode.commands.registerCommand('hello.say', async () => {
			const g = vscode.workspace.getConfiguration('hello').get('greeting');
			return vscode.window.showInformationMessage(`${g} from SabiCode!`, 'One', 'Two');
		}),
		vscode.commands.registerCommand('hello.upper', async () => {
			const editor = vscode.window.activeTextEditor;
			if (!editor) { return false; }
			const text = editor.document.getText(editor.selection);
			return editor.edit(b => b.replace(editor.selection, text.toUpperCase()));
		}),
		vscode.commands.registerCommand('hello.builtin', () => vscode.commands.executeCommand('workbench.action.toggleSidebarVisibility')),
	);
}

function deactivate() { }

module.exports = { activate, deactivate };
