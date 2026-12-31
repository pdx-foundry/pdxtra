package pdxtra;

import com.intellij.notification.Notification;
import com.intellij.notification.NotificationAction;
import com.intellij.openapi.actionSystem.ActionUiKind;
import com.intellij.openapi.actionSystem.AnActionEvent;
import com.intellij.notification.NotificationsManager;
import com.intellij.openapi.actionSystem.DataContext;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.fileEditor.*;
import com.intellij.openapi.command.WriteCommandAction;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.startup.StartupActivity;
import com.intellij.platform.lsp.api.LspClientManager;
import java.nio.file.*;
import com.intellij.openapi.vfs.LocalFileSystem;
import com.intellij.platform.lsp.api.LspClient;
import org.eclipse.lsp4j.*;
import java.util.List;
import javax.swing.Timer;

/** Compiled into the disposable IDE profile only. Exercise the same restart as Settings. */
public final class Lifecycle implements StartupActivity.DumbAware {
    private final Path run = Path.of(System.getProperty("probe.run"));
    private int step = -5;
    private VirtualFile script, plain, translation;
    private static final String FIELDS = " = { enablez = yes # keep\n choicz = yes }";
    private static final String SAVED = "l_english:\r\n key:0 \"Échos 🌍\"\r\n bad:0 \"Missing\r\n";

    @Override
    public void runActivity(Project project) {
        if (!run.resolve("mod").equals(Path.of(project.getBasePath()))) return;
        var timer = new Timer(500, null);
        timer.addActionListener(event -> ApplicationManager.getApplication().invokeLater(() -> {
            if (project.isDisposed() || (step >= 0 && !Files.exists(run.resolve("exercise")))) return;
            var workspace = project.getService(Workspace.class);
            try {
                Files.writeString(run.resolve("status"), step + " " + workspace.version + " " + workspace.status);
                switch (step) {
                    case -5 -> {
                        if (!colored(project) || !choose(project, "Not now")) return;
                        step++;
                        return;
                    }
                    case -4 -> {
                        if (!workspace.status.startsWith("Local editing only") || workspace.session != null) return;
                        Files.createFile(run.resolve("consent"));
                        workspace.useManaged();
                        step++;
                        return;
                    }
                    case -3 -> {
                        if (!workspace.status.contains("(bundled)") || workspace.session == null) return;
                        if (!workspace.session.executable.equals(workspace.managed.compatible().getFirst().path().toString())) return;
                        step++;
                        return;
                    }
                    case -2 -> {
                        if (!Files.exists(run.resolve("exercise")) || !choose(project, "Retry")) return;
                        step++;
                        return;
                    }
                    case -1 -> {
                        if (workspace.session == null || !workspace.session.executable.equals(workspace.managed.matching().path().toString())) return;
                        if (!workspace.status.contains("(bundled)")) return;
                        workspace.user.setValue(Workspace.SERVER, run.resolve("local").toString());
                    }
                    case 0 -> {
                        if (!workspace.status.contains("(bundled)") || workspace.session == null) return;
                        if (!workspace.session.executable.equals(run.resolve("local").toString())) return;
                        workspace.settings.setValue(Workspace.SEMANTIC, false, true);
                        workspace.settings.setValue(Workspace.PLAIN, "false");
                    }
                    case 1 -> {
                        if (!workspace.status.contains("(bundled)") || workspace.paths.isEmpty()) return;
                        if (workspace.paths.stream().anyMatch(path -> path.endsWith("legacy.txt"))) return;
                        if (!colored(project)) return;
                        var session = workspace.session;
                        if (session == null || session.getClientCapabilities().getTextDocument().getSemanticTokens() != null) return;
                        workspace.settings.setValue(Workspace.SEMANTIC, true, true);
                        workspace.user.setValue(Workspace.SERVER, run.resolve("missing").toString());
                    }
                    case 2 -> {
                        if (!workspace.status.contains("missing")) return;
                        if (!workspace.status.contains("Cannot start")) return;
                        workspace.user.setValue(Workspace.SERVER, run.resolve("incompatible").toString());
                    }
                    case 3 -> {
                        if (!workspace.status.contains("Installed protocol 9") || !workspace.paths.isEmpty()) return;
                        if (!colored(project)) return;
                        if (!workspace.explicitPath().equals(run.resolve("incompatible").toString())) return;
                        workspace.settings.setValue(Workspace.PLAIN, "true");
                        if (!choose(project, "Switch to managed pdx-lsp 1.3.0")) return;
                        step++;
                        return;
                    }
                    case 4 -> {
                        if (!workspace.explicitPath().isEmpty()) return;
                        if (!workspace.status.contains("(bundled)") || !colored(project)) return;
                        if (workspace.paths.stream().noneMatch(path -> path.endsWith("legacy.txt"))) return;
                        if (LspClientManager.getInstance(project).getClients(Provider.class).size() != 1) return;
                        var local = run.resolve("mod/localisation/fix_l_english.yml");
                        Files.writeString(local, SAVED);
                        translation = LocalFileSystem.getInstance().refreshAndFindFileByNioFile(local);
                        script = LocalFileSystem.getInstance().findFileByNioFile(run.resolve("mod/src/mod.pdx"));
                        var custom = run.resolve("mod/common/custom/test.txt");
                        Files.createDirectories(custom.getParent());
                        Files.writeString(custom, "other" + FIELDS);
                        plain = LocalFileSystem.getInstance().refreshAndFindFileByNioFile(custom);
                        var manifest = run.resolve("mod/pdx.toml");
                        Files.writeString(manifest, manifestText());
                        var file = LocalFileSystem.getInstance().refreshAndFindFileByNioFile(manifest);
                        FileEditorManager.getInstance(project).openFile(file, true);
                        step++;
                        return;
                    }
                    case 5 -> {
                        if (!workspace.status.contains("Invalid project configuration")) return;
                        var client = LspClientManager.getInstance(project).getClients(Provider.class).iterator().next();
                        step++;
                        ApplicationManager.getApplication().executeOnPooledThread(() -> download(client));
                        return;
                    }
                    case 6 -> {
                        if (!workspace.status.contains(Files.readString(run.resolve("pin")) + " (pinned)")) return;
                        if (!Files.readString(run.resolve("mod/pdx.toml")).equals(manifestText())) return;
                        if (!workspace.paths.contains(translation.getPath()) || !workspace.paths.contains(plain.getPath())) return;
                        FileEditorManager.getInstance(project).openFile(plain, true);
                        FileEditorManager.getInstance(project).openFile(translation, true);
                        var documents = FileDocumentManager.getInstance();
                        WriteCommandAction.runWriteCommandAction(project, () -> {
                            documents.getDocument(script).setText("probe: custom" + FIELDS);
                            var doc = documents.getDocument(translation);
                            doc.setText(doc.getText().replace("Échos", "Modifié"));
                        });
                        step++;
                        return;
                    }
                    case 7, 8, 9 -> {
                        var target = step == 7 ? script : step == 8 ? plain : translation;
                        var client = Navigation.client(project, target);
                        if (client == null) return;
                        timer.stop();
                        ApplicationManager.getApplication().executeOnPooledThread(() -> {
                            try {
                                if (apply(client, target)) step++;
                                timer.start();
                            } catch (Throwable error) {
                                error.printStackTrace();
                            }
                        });
                        return;
                    }
                    case 10 -> {
                        var documents = FileDocumentManager.getInstance();
                        String fixed = FIELDS.replace("enablez", "enabled");
                        if (!documents.getDocument(script).getText().equals("probe: custom" + fixed)) throw new AssertionError(script);
                        if (!documents.getDocument(plain).getText().equals("other" + fixed)) throw new AssertionError(plain);
                        if (!Files.readString(plain.toNioPath()).equals("other" + FIELDS)) throw new AssertionError("Early save");
                        if (!Files.readString(translation.toNioPath()).equals(SAVED)) throw new AssertionError("Early save");
                        documents.saveDocument(documents.getDocument(translation));
                        var expected = "\ufeff" + SAVED.replace("Échos", "Modifié");
                        if (!Files.readString(translation.toNioPath()).equals(expected)) throw new AssertionError("Wrong bytes");
                        var editors = FileEditorManager.getInstance(project);
                        editors.closeFile(translation);
                        editors.openFile(translation, true);
                        if (!documents.getDocument(translation).getText().contains("Modifié 🌍")) throw new AssertionError("Lost edit");
                        Files.writeString(workspace.managed.matching().path(), "#!/bin/sh\ntouch ../unexpected\n");
                    }
                    case 11 -> {
                        if (workspace.session == null || !workspace.session.executable.equals(
                                workspace.managed.compatible().getFirst().path().toString())) return;
                        if (!workspace.status.contains(Files.readString(run.resolve("pin")) + " (pinned)")) return;
                        if (!Files.readString(run.resolve("mod/pdx.toml")).equals(manifestText())) return;
                        timer.stop();
                        Files.createFile(run.resolve("exercised"));
                        return;
                    }
                }
                step++;
                workspace.restart();
            } catch (Exception error) {
                timer.stop();
                error.printStackTrace();
            }
        }));
        timer.start();
    }

    private boolean choose(Project project, String label) {
        var manager = NotificationsManager.getNotificationsManager();
        for (var notice : manager.getNotificationsOfType(Notification.class, project)) {
            if (label.startsWith("Switch") && !notice.getContent().contains("Installed protocol 9")) continue;
            if (!notice.getGroupId().equals("PDXtra") || notice.isExpired()) continue;
            for (var action : notice.getActions()) {
                if (!label.equals(action.getTemplatePresentation().getText())) continue;
                var event = AnActionEvent.createEvent(action, DataContext.EMPTY_CONTEXT, null, "probe", ActionUiKind.NONE, null);
                ((NotificationAction) action).actionPerformed(event, notice);
                return true;
            }
        }
        return false;
    }

    private String manifestText() throws java.io.IOException {
        return "[rules]\nrevision = \"" + Files.readString(run.resolve("pin")) + "\"\n";
    }

    private boolean apply(LspClient client, VirtualFile file) {
        var id = client.getDocumentIdentifier(file);
        // Query both spellings together so an unavailable provider cannot
        // count as a successful refusal for the ambiguous field.
        var range = new Range(new Position(0, 0), new Position(1, file == translation ? 0 : 7));
        var params = new CodeActionParams(id, range, new CodeActionContext(List.of()));
        var actions = client.sendRequestSync(5000, server -> server.getTextDocumentService().codeAction(params));
        if (actions.isEmpty()) return false;
        if (actions.size() != 1) throw new AssertionError(actions);
        var command = actions.getFirst().getRight().getCommand();
        if (!command.getCommand().equals("pdxtra.applyFix")) throw new AssertionError(command);
        var request = new ExecuteCommandParams(command.getCommand(), command.getArguments());
        var applied = client.sendRequestSync(5000, server -> server.getWorkspaceService().executeCommand(request));
        if (!Boolean.TRUE.equals(applied)) throw new AssertionError(applied);
        return true;
    }

    private void download(LspClient client) {
        try {
            var document = new TextDocumentIdentifier(run.resolve("mod/pdx.toml").toUri().toString());
            var range = new Range(new Position(1, 0), new Position(1, 52));
            var params = new CodeActionParams(document, range, new CodeActionContext(List.of()));
            var actions = client.sendRequestSync(5000, server -> server.getTextDocumentService().codeAction(params));
            var command = actions.getFirst().getRight().getCommand();
            if (!command.getCommand().equals("pdxtra.downloadRules")) throw new AssertionError(command);
            Files.createFile(run.resolve("approved"));
            var request = new ExecuteCommandParams(command.getCommand(), command.getArguments());
            client.sendRequestSync(10000, server -> server.getWorkspaceService().executeCommand(request));
        } catch (Exception error) {
            error.printStackTrace();
        }
    }

    private boolean colored(Project project) {
        for (var item : FileEditorManager.getInstance(project).getAllEditors()) {
            if (item instanceof TextEditor text && item.getFile().getName().equals("mod.pdx")) {
                var tokens = text.getEditor().getHighlighter().createIterator(0);
                return !tokens.atEnd() && tokens.getTokenType().getLanguage() == PdxLanguage.INSTANCE;
            }
        }
        return false;
    }
}
