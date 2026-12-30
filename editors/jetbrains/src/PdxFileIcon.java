package pdxtra;

import com.intellij.ide.FileIconProvider;
import com.intellij.openapi.project.DumbAware;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.util.IconLoader;
import com.intellij.openapi.vfs.VirtualFile;
import javax.swing.Icon;

public final class PdxFileIcon implements FileIconProvider, DumbAware {
    @Override
    public Icon getIcon(VirtualFile file, int flags, Project project) {
        if (file.isDirectory() || !"pdx".equals(file.getExtension()) || !Syntax.isUnclaimed(file)) return null;
        return IconLoader.getIcon("/icons/pdx.svg", PdxFileIcon.class);
    }
}
