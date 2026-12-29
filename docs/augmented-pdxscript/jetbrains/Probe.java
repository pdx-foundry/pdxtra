package probe;

import com.intellij.execution.configurations.GeneralCommandLine;
import com.intellij.openapi.command.WriteCommandAction;
import com.intellij.openapi.fileEditor.*;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.startup.StartupActivity;
import com.intellij.openapi.vfs.*;
import com.intellij.platform.lsp.api.*;
import java.nio.file.*;
import java.util.*;

public final class Probe implements LspIntegrationProvider, StartupActivity.DumbAware {
    private static final boolean plain = Boolean.getBoolean("probe.plain");
    private static final Path run = Path.of(System.getProperty("probe.run"));

    @Override
    public void fileOpened(Project project, VirtualFile file, LspClientStarter starter) {
        var root = Path.of(project.getBasePath());
        var descriptor = new ProjectWideLspClientDescriptor(project, "PDXtra") {
            @Override
            public boolean isSupportedFile(VirtualFile candidate) {
                if (!candidate.isInLocalFileSystem()) return false;
                var path = candidate.toNioPath();
                if (!path.startsWith(root)) return false;
                var relative = root.relativize(path).toString();
                return relative.equals("src/mod.pdx") || plain && relative.matches(
                    "events/[^/]+\\.txt|localisation/[^/]+\\.yml|interface/[^/]+\\.gfx");
            }

            @Override
            public Object createInitializationOptions() {
                return Map.of("plainGameFiles", plain, "workspaceIsProjectRoot", true);
            }

            @Override
            public GeneralCommandLine createCommandLine() {
                System.err.println("PDXtra probe launching server");
                return new GeneralCommandLine(System.getProperty("probe.python"),
                    System.getProperty("probe.tap"), System.getProperty("probe.server"),
                    run.resolve("wire.jsonl").toString()).withWorkDirectory(root.toFile());
            }
        };
        if (descriptor.isSupportedFile(file)) starter.ensureClientStarted(descriptor);
    }

    @Override
    public void runActivity(Project project) {
        if (!run.resolve("mod").equals(Path.of(project.getBasePath()))) return;
        if (Files.exists(run.resolve("server"))) {
            com.intellij.ide.util.PropertiesComponent.getInstance().setValue("pdxtra.serverPath", run.resolve("server").toString());
        }
        var files = new ArrayList<VirtualFile>();
        var originals = new HashMap<VirtualFile, String>();
        var documents = FileDocumentManager.getInstance();
        var editors = FileEditorManager.getInstance(project);
        var timer = new javax.swing.Timer(250, null);
        timer.addActionListener(event -> com.intellij.openapi.application.ApplicationManager.getApplication().invokeLater(() -> {
            try {
                for (String phase : List.of("open", "break", "restore")) {
                    if (!Files.deleteIfExists(run.resolve(phase))) continue;
                    if (phase.equals("open")) {
                        for (String name : Files.readAllLines(run.resolve("paths"))) {
                            var file = LocalFileSystem.getInstance().findFileByNioFile(run.resolve("mod").resolve(name));
                            files.add(Objects.requireNonNull(file, name));
                            originals.put(file, documents.getDocument(file).getText());
                        }
                    }
                    var observations = new ArrayList<String>();
                    for (var file : files) {
                        if (phase.equals("break")) {
                            for (var item : editors.getEditors(file)) {
                                if (item instanceof TextEditor text) {
                                    var iterator = text.getEditor().getHighlighter().createIterator(0);
                                    if (!iterator.atEnd()) Files.writeString(run.resolve("tokens.log"),
                                        run.resolve("mod").relativize(file.toNioPath()) + " " + iterator.getTokenType() + "\n",
                                        StandardOpenOption.CREATE, StandardOpenOption.APPEND);
                                }
                            }
                        }
                        var doc = documents.getDocument(file);
                        var type = file.getFileType();
                        if (phase.equals("open")) {
                            editors.openFile(file, true);
                        } else {
                            var original = originals.get(file);
                            int index = Files.exists(run.resolve("pin")) && file.getName().equals("mod.pdx")
                                ? original.indexOf("technology") + 9
                                : original.stripTrailing().length() - 1;
                            WriteCommandAction.runWriteCommandAction(project, () -> {
                                if (phase.equals("break")) doc.deleteString(index, index + 1);
                                else doc.insertString(index, original.substring(index, index + 1));
                            });
                        }
                        observations.add(run.resolve("mod").relativize(file.toNioPath()) + " " + type.getName() + " " +
                            type.getClass().getName() + " dirty=" + documents.isDocumentUnsaved(doc) +
                            " original=" + doc.getText().equals(originals.get(file)));
                    }
                    Files.write(run.resolve(phase + ".log"), observations);
                    if (phase.equals("restore")) timer.stop();
                }
            } catch (Throwable error) {
                timer.stop();
                error.printStackTrace();
            }
        }));
        com.intellij.openapi.project.DumbService.getInstance(project).runWhenSmart(timer::start);
    }
}
