package pdxtra;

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
    private int step;
    private VirtualFile script, translation;
    private static final String SAVED = "l_english:\r\n key:0 \"Échos 🌍\"\r\n bad:0 \"Missing\r\n";

    @Override
    public void runActivity(Project project) {
        if (!run.resolve("mod").equals(Path.of(project.getBasePath()))) return;
        var timer = new Timer(250, null);
        timer.addActionListener(event -> ApplicationManager.getApplication().invokeLater(() -> {
            if (!Files.exists(run.resolve("exercise")) || project.isDisposed()) return;
            var workspace = project.getService(Workspace.class);
            try {
                Files.writeString(run.resolve("status"), step + " " + workspace.version + " " + workspace.status);
                switch (step) {
                    case 0 -> {
                        if (!workspace.status.contains("(bundled)")) return;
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
                        workspace.user.setValue(Workspace.SERVER, run.resolve("server").toString());
                        workspace.settings.setValue(Workspace.PLAIN, "true");
                    }
                    case 4 -> {
                        if (!workspace.status.contains("(bundled)") || !colored(project)) return;
                        if (workspace.paths.stream().noneMatch(path -> path.endsWith("legacy.txt"))) return;
                        if (LspClientManager.getInstance(project).getClients(Provider.class).size() != 1) return;
                        var local = run.resolve("mod/localisation/fix_l_english.yml");
                        Files.writeString(local, SAVED);
                        translation = LocalFileSystem.getInstance().refreshAndFindFileByNioFile(local);
                        script = LocalFileSystem.getInstance().findFileByNioFile(run.resolve("mod/src/mod.pdx"));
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
                        if (!workspace.paths.contains(translation.getPath())) return;
                        FileEditorManager.getInstance(project).openFile(translation, true);
                        var documents = FileDocumentManager.getInstance();
                        WriteCommandAction.runWriteCommandAction(project, () -> {
                            documents.getDocument(script).setText("probe: custom = { enablez = yes # keep\n}");
                            var doc = documents.getDocument(translation);
                            doc.setText(doc.getText().replace("Échos", "Modifié"));
                        });
                        step++;
                        return;
                    }
                    case 7, 8 -> {
                        var target = step == 7 ? script : translation;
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
                    case 9 -> {
                        var documents = FileDocumentManager.getInstance();
                        var text = documents.getDocument(script).getText();
                        if (!text.equals("probe: custom = { enabled = yes # keep\n}")) throw new AssertionError(text);
                        if (!Files.readString(translation.toNioPath()).equals(SAVED)) throw new AssertionError("Early save");
                        documents.saveDocument(documents.getDocument(translation));
                        var expected = "\ufeff" + SAVED.replace("Échos", "Modifié");
                        if (!Files.readString(translation.toNioPath()).equals(expected)) throw new AssertionError("Wrong bytes");
                        var editors = FileEditorManager.getInstance(project);
                        editors.closeFile(translation);
                        editors.openFile(translation, true);
                        if (!documents.getDocument(translation).getText().contains("Modifié 🌍")) throw new AssertionError("Lost edit");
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

    private String manifestText() throws java.io.IOException {
        return "[rules]\nrevision = \"" + Files.readString(run.resolve("pin")) + "\"\n";
    }

    private boolean apply(LspClient client, VirtualFile file) {
        var id = client.getDocumentIdentifier(file);
        var range = new Range(new Position(0, 0), new Position(1, 0));
        var params = new CodeActionParams(id, range, new CodeActionContext(List.of()));
        var actions = client.sendRequestSync(5000, server -> server.getTextDocumentService().codeAction(params));
        if (actions.isEmpty()) return false;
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
                return !tokens.atEnd() && tokens.getTokenType().toString().contains("source.pdxtra");
            }
        }
        return false;
    }
}
