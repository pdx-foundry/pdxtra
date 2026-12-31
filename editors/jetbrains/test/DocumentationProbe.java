package pdxtra;

import com.intellij.codeInsight.lookup.Lookup;
import com.intellij.codeInsight.lookup.LookupManager;
import com.intellij.codeInsight.lookup.impl.LookupImpl;
import com.intellij.ide.DataManager;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.command.WriteCommandAction;
import com.intellij.openapi.editor.Editor;
import com.intellij.openapi.editor.ScrollType;
import com.intellij.openapi.editor.actionSystem.TypedAction;
import com.intellij.openapi.fileEditor.FileEditorManager;
import com.intellij.openapi.fileEditor.OpenFileDescriptor;
import com.intellij.openapi.project.DumbService;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.startup.StartupActivity;
import com.intellij.openapi.vfs.LocalFileSystem;
import com.intellij.psi.PsiDocumentManager;
import java.awt.Component;
import java.awt.Container;
import java.awt.Window;
import java.awt.event.MouseEvent;
import java.awt.image.BufferedImage;
import java.nio.file.Files;
import java.nio.file.Path;
import javax.swing.JEditorPane;
import javax.swing.Timer;

/** Exercise the built-in documentation popup in a disposable IDEA profile. */
public final class DocumentationProbe implements StartupActivity.DumbAware {
    private final Path run = Path.of(System.getProperty("probe.run"));
    private final Timer timer = new Timer(200, null);
    private boolean requested;
    private int readyTicks;
    private Editor editor;
    private String before;
    private String first;
    private String accepted;

    @Override
    public void runActivity(Project project) {
        if (!run.resolve("mod").equals(Path.of(project.getBasePath()))) return;
        timer.addActionListener(event -> ApplicationManager.getApplication().invokeLater(() -> {
            if (!timer.isRunning() || project.isDisposed() || !Files.exists(run.resolve("exercise"))) return;
            try {
                tick(project);
            } catch (Throwable error) {
                timer.stop();
                error.printStackTrace();
                try { Files.writeString(run.resolve("unexpected"), error.toString()); } catch (Exception ignored) {}
            }
        }));
        timer.start();
    }

    private void tick(Project project) throws Exception {
        if ("completion-images".equals(System.getProperty("probe.mode"))) {
            completion(project);
            return;
        }
        if (!requested) {
            var file = LocalFileSystem.getInstance().findFileByNioFile(run.resolve("mod/src/mod.pdx"));
            var manager = FileEditorManager.getInstance(project);
            editor = manager.openTextEditor(new OpenFileDescriptor(project, file), true);
            if (Navigation.client(project, file) == null) return;
            requested = true;
            Files.writeString(run.resolve("status"), "Waiting for image hover");
            manager.runWhenLoaded(editor, () -> {
                int offset = editor.getDocument().getText().indexOf("GFX_probe") + 2;
                editor.getCaretModel().moveToOffset(offset);
                editor.getScrollingModel().scrollToCaret(ScrollType.CENTER);
                editor.getScrollingModel().runActionOnScrollingFinished(() -> {
                    var point = editor.offsetToXY(offset);
                    var component = editor.getContentComponent();
                    component.dispatchEvent(new MouseEvent(component, MouseEvent.MOUSE_MOVED,
                        System.currentTimeMillis(), 0, point.x + 1, point.y + editor.getLineHeight() / 2, 0, false));
                });
            });
            return;
        }
        if (visible("GFX_probe")) done();
    }

    private void done() throws Exception {
        timer.stop();
        Files.createFile(run.resolve("exercised"));
    }

    private void completion(Project project) throws Exception {
        if (editor == null) {
            var file = LocalFileSystem.getInstance().findFileByNioFile(run.resolve("mod/src/mod.pdx"));
            if (Navigation.client(project, file) == null) return;
            var manager = FileEditorManager.getInstance(project);
            editor = manager.openTextEditor(new OpenFileDescriptor(project, file), true);
            editor.getContentComponent().requestFocusInWindow();
            manager.runWhenLoaded(editor, () -> requested = true);
            return;
        }
        if (!requested) return;
        var doc = editor.getDocument();
        if (before == null) {
            // Other plugins can add library roots just after the editor opens.
            // Indexing cancels any automatic completion already in progress.
            if (DumbService.isDumb(project)) {
                readyTicks = 0;
                return;
            }
            if (++readyTicks < 6) return;
            before = doc.getText().replace("GFX_probe", "GFX_");
            int end = before.indexOf("GFX_") + 4;
            WriteCommandAction.runWriteCommandAction(project, () ->
                doc.setText(before.substring(0, end - 1) + before.substring(end)));
            editor.getCaretModel().moveToOffset(end - 1);
            PsiDocumentManager.getInstance(project).commitDocument(doc);
            TypedAction.getInstance().actionPerformed(editor, before.charAt(end - 1),
                DataManager.getInstance().getDataContext(editor.getContentComponent()));
            Files.writeString(run.resolve("status"), "Waiting for automatic completion");
            return;
        }
        if (accepted != null) {
            if (!doc.getText().equals(before.replace("GFX_", accepted))) throw new AssertionError(doc.getText());
            done();
            return;
        }
        var lookup = (LookupImpl) LookupManager.getActiveLookup(editor);
        if (lookup == null || lookup.isCalculating() || lookup.getCurrentItem() == null) return;
        var item = lookup.getCurrentItem();
        var label = item.getLookupString();
        Files.writeString(run.resolve("status"), "Selected " + label + " after " + first + " items " + lookup.getItems().size());
        if (!doc.getText().equals(before)) throw new AssertionError("Preview changed the document");
        if (!visible(label)) return;
        if (first == null) {
            first = label;
            lookup.setCurrentItem(lookup.getItems().stream().filter(other -> !other.getLookupString().equals(first))
                .findFirst().orElseThrow());
        } else if (!first.equals(label)) {
            accepted = label;
            lookup.finishLookup(Lookup.NORMAL_SELECT_CHAR, item);
        }
    }

    private boolean visible(String label) {
        int color = label.equals("GFX_probe") ? 0xff17ce61 : 0xffe55138;
        for (var window : Window.getWindows()) {
            if (window.isShowing() && previewVisible(window, label, color)) return true;
        }
        return false;
    }

    private boolean previewVisible(Component component, String label, int color) {
        if (!component.isShowing()) return false;
        if (component instanceof JEditorPane pane && pane.getText().contains(label)
                && pane.getText().contains("128 × 48")) {
            if (pane.getWidth() < 1 || pane.getHeight() < 1) return false;
            var pixels = new BufferedImage(pane.getWidth(), pane.getHeight(), BufferedImage.TYPE_INT_RGB);
            var graphics = pixels.createGraphics();
            try { pane.paint(graphics); } finally { graphics.dispose(); }
            int matches = 0;
            for (int y = 0; y < pixels.getHeight(); y++) {
                for (int x = 0; x < pixels.getWidth(); x++) {
                    if (pixels.getRGB(x, y) == color) matches++;
                }
            }
            return matches > 1000;
        }
        if (component instanceof Container container) {
            for (var child : container.getComponents()) if (previewVisible(child, label, color)) return true;
        }
        return false;
    }
}
