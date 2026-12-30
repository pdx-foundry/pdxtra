package pdxtra;

import com.intellij.openapi.actionSystem.ActionUpdateThread;
import com.intellij.openapi.actionSystem.AnActionEvent;
import com.intellij.openapi.actionSystem.ToggleAction;

public final class ScopeHints extends ToggleAction {
    @Override
    public ActionUpdateThread getActionUpdateThread() {
        return ActionUpdateThread.BGT;
    }

    @Override
    public boolean isSelected(AnActionEvent event) {
        var project = event.getProject();
        return project != null && project.getService(Workspace.class).scopeHints;
    }

    @Override
    public void setSelected(AnActionEvent event, boolean enabled) {
        var project = event.getProject();
        if (project == null) return;
        project.getService(Workspace.class).setScopeHints(enabled);
    }
}
