package pdxtra;

import com.intellij.application.options.CodeStyle;
import com.intellij.codeInsight.completion.CodeCompletionHandlerBase;
import com.intellij.codeInsight.completion.CompletionType;
import com.intellij.codeInsight.lookup.*;
import com.intellij.codeInsight.lookup.impl.LookupImpl;
import com.intellij.codeInsight.template.impl.TemplateManagerImpl;
import com.intellij.ide.DataManager;
import com.intellij.openapi.actionSystem.IdeActions;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.command.WriteCommandAction;
import com.intellij.openapi.editor.Editor;
import com.intellij.openapi.editor.actionSystem.EditorActionManager;
import com.intellij.openapi.editor.actionSystem.TypedAction;
import com.intellij.openapi.fileEditor.FileEditorManager;
import com.intellij.openapi.fileEditor.OpenFileDescriptor;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.startup.StartupActivity;
import com.intellij.openapi.vfs.LocalFileSystem;
import com.intellij.psi.PsiDocumentManager;
import com.intellij.psi.codeStyle.LanguageCodeStyleSettingsProvider;
import java.nio.file.*;
import javax.swing.Timer;

/** Exercise IDEA's real popup, text edits and live template stops. */
public final class CompletionProbe implements StartupActivity.DumbAware {
    private final Path run = Path.of(System.getProperty("probe.run"));
    private final Timer timer = new Timer(200, null);
    private enum Phase { OPEN, FUNCTION, SELECT_FUNCTION, NAME, PARAMS, BODY, COLON, SELECT_KIND, KIND,
                         EDIT, SELECT_EDIT, PRESERVED }
    private Phase phase = Phase.OPEN;
    private Editor editor;
    private String original;

    @Override
    public void runActivity(Project project) {
        if (!run.resolve("mod").equals(Path.of(project.getBasePath()))) return;
        timer.addActionListener(event -> ApplicationManager.getApplication().invokeLater(() -> {
            if (!timer.isRunning() || !Files.exists(run.resolve("exercise")) || project.isDisposed()) return;
            try {
                tick(project);
            } catch (Throwable error) {
                timer.stop();
                error.printStackTrace();
                try {
                    Files.writeString(run.resolve("unexpected"), phase + " " + error);
                } catch (Exception ignored) {}
            }
        }));
        timer.start();
    }

    private void tick(Project project) throws Exception {
        if (phase == Phase.OPEN) {
            if (!project.getService(Workspace.class).status.startsWith("Full")) return;
            checkCodeStylePage(project);
            var file = LocalFileSystem.getInstance().findFileByNioFile(run.resolve("mod/src/mod.pdx"));
            editor = FileEditorManager.getInstance(project).openTextEditor(new OpenFileDescriptor(project, file), true);
            editor.getContentComponent().requestFocusInWindow();
            original = editor.getDocument().getText();
            indent(project, false);
            input(project, "scripted_t|");
            phase = Phase.FUNCTION;
            return;
        }
        var doc = editor.getDocument();
        int caret = editor.getCaretModel().getOffset();
        var content = doc.getText().substring(0, caret) + "|" + doc.getText().substring(caret);
        Files.writeString(run.resolve("status"), phase + " " + content);
        switch (phase) {
            case FUNCTION -> {
                type('r');
                phase = Phase.SELECT_FUNCTION;
            }
            case SELECT_FUNCTION -> {
                if (choose("scripted_trigger", "declaration")) phase = Phase.NAME;
            }
            case NAME -> {
                require("name".equals(editor.getSelectionModel().getSelectedText()), content);
                WriteCommandAction.runWriteCommandAction(project, () -> TemplateManagerImpl.getTemplateState(editor).nextTab());
                phase = Phase.PARAMS;
            }
            case PARAMS -> {
                require(content.contains("name(|)"), content);
                WriteCommandAction.runWriteCommandAction(project, () -> TemplateManagerImpl.getTemplateState(editor).nextTab());
                phase = Phase.BODY;
            }
            case BODY -> {
                require(content.equals("scripted_trigger name() {\n  |\n}"), content);
                indent(project, true);
                input(project, "tech_a|");
                phase = Phase.COLON;
            }
            case COLON -> {
                type(':');
                phase = Phase.SELECT_KIND;
            }
            case SELECT_KIND -> {
                if (choose("technology", "registry kind")) phase = Phase.KIND;
            }
            case KIND -> {
                require(content.equals("tech_a: technology = {\n\t|\n}"), content);
                // A nested block typed at the final template stop must use the
                // same indentation as the body inserted by the completion.
                var nested = "prerequisites = {\n\n\t}";
                WriteCommandAction.runWriteCommandAction(project, () -> doc.insertString(caret, nested));
                editor.getCaretModel().moveToOffset(doc.getTextLength() - 2);
                var enter = EditorActionManager.getInstance().getActionHandler(IdeActions.ACTION_EDITOR_ENTER);
                var context = DataManager.getInstance().getDataContext(editor.getContentComponent());
                WriteCommandAction.runWriteCommandAction(project, () -> enter.execute(editor, null, context));
                require(doc.getText().endsWith("\t" + nested + "\n\t\n}")
                    && editor.getCaretModel().getOffset() == doc.getTextLength() - 2, doc.getText());
                input(project, "tech_b: tec| = { cost = 42 }");
                phase = Phase.EDIT;
            }
            case EDIT -> {
                CodeCompletionHandlerBase.createHandler(CompletionType.BASIC).invokeCompletion(project, editor);
                phase = Phase.SELECT_EDIT;
            }
            case SELECT_EDIT -> {
                if (choose("technology", "registry kind")) phase = Phase.PRESERVED;
            }
            case PRESERVED -> {
                require(content.equals("tech_b: technology| = { cost = 42 }"), content);
                timer.stop();
                CodeStyle.dropTemporarySettings(project);
                WriteCommandAction.runWriteCommandAction(project, () -> doc.setText(original));
                Files.createFile(run.resolve("exercised"));
            }
        }
    }

    private void type(char ch) {
        TypedAction.getInstance().actionPerformed(editor, ch,
            DataManager.getInstance().getDataContext(editor.getContentComponent()));
    }

    private void checkCodeStylePage(Project project) {
        var provider = LanguageCodeStyleSettingsProvider.forLanguage(PdxLanguage.INSTANCE);
        require(provider instanceof PdxCodeStyle && provider.hasSettingsPage(), provider);
        var settings = CodeStyle.getSettings(project).clone();
        var page = provider.createConfigurable(settings, settings.clone());
        try {
            require(page.createComponent() != null, page);
            page.reset();
        } finally {
            page.disposeUIResources();
        }
    }

    private void input(Project project, String content) {
        var doc = editor.getDocument();
        WriteCommandAction.runWriteCommandAction(project, () -> doc.setText(content.replace("|", "")));
        editor.getCaretModel().moveToOffset(content.indexOf('|'));
        PsiDocumentManager.getInstance(project).commitDocument(doc);
    }

    private void indent(Project project, boolean tabs) {
        var settings = CodeStyle.getSettings(project).clone();
        var options = settings.getLanguageIndentOptions(PdxLanguage.INSTANCE);
        options.INDENT_SIZE = options.TAB_SIZE = 2;
        options.USE_TAB_CHARACTER = tabs;
        CodeStyle.setTemporarySettings(project, settings);
        options.associateWithDocument(editor.getDocument());
        var effective = CodeStyle.getIndentOptions(project, editor.getDocument());
        require(effective.INDENT_SIZE == 2 && effective.USE_TAB_CHARACTER == tabs, effective);
    }

    private boolean choose(String label, String detail) {
        var lookup = (LookupImpl) LookupManager.getActiveLookup(editor);
        if (lookup == null) return editor.getDocument().getText().contains(label);
        if (lookup.isCalculating()) return false;
        var items = lookup.getItems().stream().filter(it -> it.getAllLookupStrings().contains(label)).toList();
        require(items.size() == 1, items);
        var presentation = new LookupElementPresentation();
        items.getFirst().renderElement(presentation);
        require(label.equals(presentation.getItemText()) && detail.equals(presentation.getTypeText())
            && presentation.getIcon() != null, presentation);
        lookup.finishLookup(Lookup.NORMAL_SELECT_CHAR, items.getFirst());
        return true;
    }

    private static void require(boolean condition, Object info) {
        if (!condition) throw new AssertionError(info);
    }
}
