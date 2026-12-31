package pdxtra;

import com.intellij.ide.DataManager;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.command.WriteCommandAction;
import com.intellij.openapi.editor.actionSystem.TypedAction;
import com.intellij.openapi.editor.ex.EditorEx;
import com.intellij.openapi.editor.impl.DocumentMarkupModel;
import com.intellij.openapi.editor.impl.view.CaretData;
import com.intellij.openapi.editor.impl.view.IterationState;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.fileEditor.FileEditorManager;
import com.intellij.openapi.fileEditor.OpenFileDescriptor;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.startup.StartupActivity;
import com.intellij.openapi.vfs.LocalFileSystem;
import java.awt.Color;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import javax.swing.Timer;
import org.eclipse.lsp4j.DidChangeWatchedFilesParams;
import org.eclipse.lsp4j.FileChangeType;
import org.eclipse.lsp4j.FileEvent;

/** Check the colors IDEA paints between keystrokes, including while a check is pending. */
public final class HighlightProbe implements StartupActivity.DumbAware {
    private static final String COMMENT = "#abcdefghijklmnopqrstuvwxyz";
    private enum Phase { OPEN, INITIAL, TYPE, REMOVED, RESTORED, RELOAD }
    private final Path run = Path.of(System.getProperty("probe.run"));
    private final Timer timer = new Timer(6, null);
    private Phase phase = Phase.OPEN;
    private EditorEx editor;
    private List<Color> baseline;
    private int typed;
    private int samples;
    private long next;

    @Override
    public void runActivity(Project project) {
        if (!run.resolve("mod").equals(Path.of(project.getBasePath()))) return;
        timer.addActionListener(event -> ApplicationManager.getApplication().invokeLater(() -> {
            if (project.isDisposed()) timer.stop();
            if (!timer.isRunning()) return;
            try {
                var previous = phase;
                tick(project);
                if (phase != previous) Files.writeString(run.resolve("status"), phase.toString());
            } catch (Throwable error) {
                timer.stop();
                error.printStackTrace();
                try { Files.writeString(run.resolve("unexpected"), phase + " " + error); } catch (Exception ignored) {}
            }
        }));
        timer.start();
    }

    private boolean colored(String name, String type) {
        var doc = editor.getDocument();
        int start = doc.getText().indexOf(name);
        var key = SemanticColors.key(type, List.of());
        var markup = DocumentMarkupModel.forDocument(doc, editor.getProject(), true);
        for (var range : markup.getAllHighlighters()) {
            if (range.getStartOffset() == start && range.getEndOffset() == start + name.length()
                    && key.equals(range.getTextAttributesKey())) return true;
        }
        return false;
    }

    private Color foreground(String name) {
        var doc = editor.getDocument();
        int start = doc.getText().indexOf(name);
        var caret = CaretData.createCaretData(doc, editor.getCaretModel());
        var state = new IterationState(editor, start, doc.getTextLength(), caret, false, false, true, false);
        var color = state.getMergedAttributes().getForegroundColor();
        return color != null ? color : editor.getColorsScheme().getDefaultForeground();
    }

    private List<Color> colors() {
        return List.of(foreground("tech_probe"), foreground("technology"), foreground("cost"), foreground("1"));
    }

    private void renameTrigger(Project project, String name) {
        var file = LocalFileSystem.getInstance().findFileByNioFile(run.resolve("mod/common/scripted_triggers/check.txt"));
        var doc = FileDocumentManager.getInstance().getDocument(file);
        WriteCommandAction.runWriteCommandAction(project, () -> doc.replaceString(0, "check_ready".length(), name));
    }

    private void tick(Project project) throws Exception {
        long now = System.nanoTime() / 1_000_000;
        if (phase == Phase.OPEN) {
            if (!Files.exists(run.resolve("exercise"))) return;
            var file = LocalFileSystem.getInstance().findFileByNioFile(run.resolve("mod/src/mod.pdx"));
            editor = (EditorEx) FileEditorManager.getInstance(project).openTextEditor(new OpenFileDescriptor(project, file), true);
            phase = Phase.INITIAL;
            return;
        }
        if (phase == Phase.INITIAL) {
            if (!colored("tech_probe", "gameIdDeclaration") || !colored("technology", "type")
                    || !colored("cost", "property") || !colored("check_ready", "pdxTrigger")) return;
            editor.getCaretModel().moveToOffset(0);
            baseline = colors();
            phase = Phase.TYPE;
        }
        if (phase != Phase.RELOAD) {
            var current = colors();
            samples++;
            if (!baseline.equals(current)) {
                throw new AssertionError("Colors changed after " + typed + " keys: " + baseline + " -> " + current);
            }
        }
        switch (phase) {
            case TYPE -> {
                if (now < next) return;
                if (typed < COMMENT.length()) {
                    TypedAction.getInstance().actionPerformed(editor, COMMENT.charAt(typed++),
                        DataManager.getInstance().getDataContext(editor.getContentComponent()));
                    next = now + (typed == COMMENT.length() ? 500 : 125);
                    return;
                }
                if (!editor.getDocument().getText().startsWith(COMMENT + "\n")) throw new AssertionError("Typing failed");
                renameTrigger(project, "check_other");
                phase = Phase.REMOVED;
            }
            case REMOVED -> {
                if (colored("check_ready", "pdxTrigger")) return;
                renameTrigger(project, "check_ready");
                phase = Phase.RESTORED;
            }
            case RESTORED -> {
                if (!colored("check_ready", "pdxTrigger")) return;
                if (colored("game_ready", "pdxTrigger")) throw new AssertionError("Game loaded too early");
                // Simulate a server reload without an accompanying edit in the IDE.
                Files.move(run.resolve("pending-game"), run.resolve("game"));
                var event = new FileEvent(run.resolve("mod/descriptor.mod").toUri().toString(), FileChangeType.Changed);
                Navigation.client(project, editor.getVirtualFile()).sendNotification(server -> {
                    server.getWorkspaceService().didChangeWatchedFiles(new DidChangeWatchedFilesParams(List.of(event)));
                    return kotlin.Unit.INSTANCE;
                });
                phase = Phase.RELOAD;
            }
            case RELOAD -> {
                if (!project.getService(Workspace.class).status.startsWith("Full") || !colored("game_ready", "pdxTrigger")) return;
                if (!baseline.equals(colors())) throw new AssertionError("Colors missing after reload");
                timer.stop();
                Files.writeString(run.resolve("status"), typed + " keys, " + samples + " stable samples, trigger updates and reload passed");
                Files.createFile(run.resolve("exercised"));
            }
        }
    }
}
