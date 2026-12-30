package pdxtra;

import com.intellij.openapi.util.text.StringUtil;
import com.intellij.openapi.project.Project;
import com.intellij.psi.search.GlobalSearchScope;
import com.intellij.psi.search.ProjectAwareVirtualFile;
import com.intellij.testFramework.LightVirtualFile;
import org.jetbrains.plugins.textmate.TextMateFileType;

/** An in-memory editor document using the private PDXtra grammar. */
final class ReadOnlyTab extends LightVirtualFile implements ProjectAwareVirtualFile {
    private final String title;
    private final String source;

    ReadOnlyTab(String title, String source, String text) {
        // IDEA's standard declaration chooser displays getName(), even for
        // identically named files and ranges from separate providers.
        super(source.replace('/', '›').replace('\\', '›') + "." + Syntax.GRAMMAR_EXTENSION,
            TextMateFileType.INSTANCE, StringUtil.convertLineSeparators(text));
        this.title = title;
        this.source = source;
        setWritable(false);
    }

    @Override
    public String getPresentableName() {
        return title;
    }

    @Override
    public String getPresentableUrl() {
        return source;
    }

    @Override
    public boolean isInProject(Project project) {
        var original = getOriginalFile();
        return original != null && GlobalSearchScope.projectScope(project).contains(original);
    }

    @Override
    public boolean isWritable() {
        return false;
    }
}
