package pdxtra;

import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.fileEditor.*;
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
