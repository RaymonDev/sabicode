// ESM extension (like Prettier 12): named imports from 'vscode'.
import { commands, window, Uri } from 'vscode';
import * as vscode from 'vscode';

export function activate(context) {
	context.subscriptions.push(commands.registerCommand('esm.hi', () => window.showInformationMessage(`esm ${vscode.version} ${Uri.file('/x').scheme}`, 'Ok')));
}
