package pdxtra;

import com.intellij.openapi.actionSystem.*;
import com.intellij.openapi.ui.DialogWrapper;
import com.intellij.util.ui.FormBuilder;
import javax.swing.*;

public final class Settings extends AnAction {
    @Override
    public void actionPerformed(AnActionEvent event) {
        if (event.getProject() != null) show(event.getProject().getService(Workspace.class));
    }

    static void show(Workspace workspace) {
        var path = new JTextField(workspace.explicitPath(), 45);
        var colors = new JCheckBox("Use semantic colors", workspace.semanticColors());
        var plain = new JCheckBox("Check plain game files", workspace.plain());
        var session = workspace.session;
        var status = new JTextArea("pdx-lsp " + workspace.version + "\n"
            + (session == null ? "" : session.executable + "\n") + workspace.status, 6, 45);
        status.setEditable(false);
        status.setLineWrap(true);
        status.setWrapStyleWord(true);
        var dialog = new DialogWrapper(workspace.project) {
            {
                setTitle("PDXtra Status and Settings");
                setOKButtonText("Apply and Restart");
                init();
            }

            @Override
            protected JComponent createCenterPanel() {
                var form = FormBuilder.createFormBuilder().addComponent(new JScrollPane(status))
                    .addLabeledComponent("Server path override", path);
                if (workspace.managed != null) {
                    var use = new JButton("Use matching pdx-lsp (download if needed)");
                    use.addActionListener(event -> {
                        close(CANCEL_EXIT_CODE);
                        workspace.useManaged();
                    });
                    form.addComponent(use);
                }
                return form.addComponent(plain).addComponent(colors).getPanel();
            }
        };
        if (dialog.showAndGet()) {
            workspace.user.setValue(Workspace.SERVER, path.getText().strip());
            workspace.settings.setValue(Workspace.PLAIN, Boolean.toString(plain.isSelected()));
            workspace.settings.setValue(Workspace.SEMANTIC, colors.isSelected(), true);
            workspace.restart();
        }
    }
}
