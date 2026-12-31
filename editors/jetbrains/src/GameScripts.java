package pdxtra;

import com.intellij.lang.Language;
import com.intellij.openapi.file.exclude.OverrideFileTypeManager;
import com.intellij.openapi.fileEditor.FileEditorManager;
import com.intellij.openapi.fileTypes.PlainTextFileType;
import com.intellij.openapi.project.DumbAware;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.psi.LanguageSubstitutor;
import com.intellij.util.FileContentUtilCore;
import java.util.ArrayList;
import java.util.Set;

/** Supply a script dialect to selected Plain Text files without taking over their extensions. */
public final class GameScripts extends LanguageSubstitutor implements DumbAware {
    static boolean isScript(VirtualFile file) {
        return file.getFileType() == PlainTextFileType.INSTANCE && !"yml".equals(file.getExtension())
            && !file.getName().equals("pdx.toml") && !OverrideFileTypeManager.getInstance().isMarkedPlainText(file);
    }

    @Override
    public Language getLanguage(VirtualFile file, Project project) {
        var workspace = project.getServiceIfCreated(Workspace.class);
        if (workspace == null || !workspace.selected(file) || !isScript(file)) return null;
        return PdxLanguage.Game.INSTANCE;
    }

    // The editor can already have a Plain Text highlighter before it has a cached
    // PSI file. Reparse on a selection change even during asynchronous tab loading.
    static void refresh(Workspace workspace, Set<String> previous) {
        var changed = new ArrayList<VirtualFile>();
        for (var file : FileEditorManager.getInstance(workspace.project).getOpenFiles()) {
            if (previous.contains(file.getPath()) == workspace.selected(file)) continue;
            if (isScript(file)) changed.add(file);
        }
        if (!changed.isEmpty()) FileContentUtilCore.reparseFiles(changed);
    }
}
