package pdxtra;

import com.intellij.ide.plugins.PluginManagerCore;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.editor.ex.EditorEx;
import com.intellij.openapi.editor.highlighter.*;
import com.intellij.openapi.extensions.PluginId;
import com.intellij.openapi.fileEditor.*;
import com.intellij.openapi.file.exclude.OverrideFileTypeManager;
import com.intellij.openapi.fileTypes.*;
import com.intellij.openapi.util.Key;
import com.intellij.openapi.vfs.VirtualFile;
import org.jetbrains.plugins.textmate.TextMateFileType;
import org.jetbrains.plugins.textmate.TextMateService;
import com.intellij.testFramework.LightVirtualFile;
import org.jetbrains.plugins.textmate.api.TextMateBundleProvider;
import org.jetbrains.plugins.textmate.language.syntax.highlighting.TextMateEditorHighlighterProvider;
import java.util.List;

public final class Syntax implements TextMateBundleProvider {
    static final String GRAMMAR_EXTENSION = "pdxtra-syntax";
    private static final Key<Boolean> WATCHING = Key.create("pdxtra.watching");
    private static final Key<EditorHighlighter> OWN = Key.create("pdxtra.syntax");

    @Override
    public List<PluginBundle> getBundles() {
        var plugin = PluginManagerCore.getPlugin(PluginId.getId("pdxtra"));
        return List.of(new PluginBundle("PDXtra", plugin.getPluginPath().resolve("grammar")));
    }

    static void refresh(Workspace workspace) {
        var app = ApplicationManager.getApplication();
        app.executeOnPooledThread(() -> {
            if (TextMateService.getInstance().getLanguageDescriptorByExtension(GRAMMAR_EXTENSION) == null) return;
            app.invokeLater(() -> apply(workspace));
        });
    }

    static boolean isUnclaimed(VirtualFile file) {
        var type = file.getFileType();
        return type == UnknownFileType.INSTANCE || (type == PlainTextFileType.INSTANCE
            && !OverrideFileTypeManager.getInstance().isMarkedPlainText(file));
    }

    private static void apply(Workspace workspace) {
        if (workspace.project.isDisposed()) return;
        for (var item : FileEditorManager.getInstance(workspace.project).getAllEditors()) {
            if (!(item instanceof TextEditor text) || !(text.getEditor() instanceof EditorEx editor)) continue;
            var file = item.getFile();
            if (file == null) continue;
            boolean pdx = "pdx".equals(file.getExtension());
            boolean script = workspace.selected(file) && !"yml".equals(file.getExtension())
                && !"pdx.toml".equals(file.getName());
            boolean unclaimed = isUnclaimed(file);
            if (pdx && !unclaimed) workspace.conflict(file.getFileType().getName());

            var factory = EditorHighlighterFactory.getInstance();
            if (!unclaimed || !(pdx || script)) {
                if (editor.getUserData(OWN) == editor.getHighlighter()) {
                    editor.setHighlighter(factory.createEditorHighlighter(workspace.project, file));
                    editor.putUserData(OWN, null);
                }
                continue;
            }
            if (editor.getUserData(OWN) == editor.getHighlighter()) continue;
            // File-type detection can replace a plain editor's highlighter after fileOpened.
            if (editor.getUserData(WATCHING) == null) {
                editor.putUserData(WATCHING, true);
                editor.addPropertyChangeListener(event -> {
                    if (EditorEx.PROP_HIGHLIGHTER.equals(event.getPropertyName())
                        && editor.getUserData(OWN) != event.getNewValue()) refresh(workspace);
                }, item);
            }
            var grammar = new LightVirtualFile("script." + GRAMMAR_EXTENSION, TextMateFileType.INSTANCE, "");
            var highlighter = new TextMateEditorHighlighterProvider().getEditorHighlighter(
                workspace.project, TextMateFileType.INSTANCE, grammar, editor.getColorsScheme());
            editor.putUserData(OWN, highlighter);
            editor.setHighlighter(highlighter);
        }
    }
}
