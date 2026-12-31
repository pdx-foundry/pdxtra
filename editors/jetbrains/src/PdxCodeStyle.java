package pdxtra;

import com.intellij.application.options.*;
import com.intellij.lang.Language;
import com.intellij.psi.codeStyle.CodeStyleConfigurable;
import com.intellij.psi.codeStyle.CodeStyleSettings;
import com.intellij.psi.codeStyle.LanguageCodeStyleSettingsProvider;

/** Share the IDE's per-project tabs and indents between typing, formatting and templates. */
public final class PdxCodeStyle extends LanguageCodeStyleSettingsProvider {
    @Override public Language getLanguage() { return PdxLanguage.INSTANCE; }
    @Override public IndentOptionsEditor getIndentOptionsEditor() { return new IndentOptionsEditor(this); }

    @Override
    public String getCodeSample(SettingsType type) {
        return """
            new_situation: situation_type = {
                monthly_progress = {
                    base = 1
                }
            }
            """;
    }

    @Override
    public CodeStyleConfigurable createConfigurable(CodeStyleSettings settings, CodeStyleSettings model) {
        var language = getLanguage();
        return new CodeStyleAbstractConfigurable(settings, model, language.getDisplayName()) {
            @Override
            protected CodeStyleAbstractPanel createPanel(CodeStyleSettings settings) {
                return new TabbedLanguageCodeStylePanel(language, settings, model) {
                    @Override
                    protected void initTabs(CodeStyleSettings settings) {
                        addIndentOptionsTab(settings);
                    }
                };
            }
        };
    }
}
