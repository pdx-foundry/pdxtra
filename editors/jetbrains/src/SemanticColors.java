package pdxtra;

import com.intellij.ide.highlighter.custom.CustomHighlighterColors;
import com.intellij.openapi.editor.colors.EditorColorsScheme;
import com.intellij.openapi.editor.colors.TextAttributesKey;
import com.intellij.openapi.editor.highlighter.EditorHighlighter;
import com.intellij.openapi.editor.highlighter.EditorHighlighterFactory;
import com.intellij.openapi.fileTypes.SyntaxHighlighter;
import com.intellij.openapi.options.colors.AttributesDescriptor;
import com.intellij.openapi.options.colors.ColorDescriptor;
import com.intellij.openapi.options.colors.EditorHighlightingProvidingColorSettingsPage;
import com.intellij.openapi.util.IconLoader;
import java.util.List;
import java.util.Map;
import java.util.stream.Collectors;
import javax.swing.Icon;

import static com.intellij.openapi.editor.DefaultLanguageHighlighterColors.*;

/** Semantic roles shared by the language client and the color scheme preview. */
public final class SemanticColors implements EditorHighlightingProvidingColorSettingsPage {
    private static final Map<String, AttributesDescriptor> SETTINGS = Map.ofEntries(
        role("type", "Types and registry names", KEYWORD),
        role("namespace", "Modules and namespaces", METADATA),
        role("gameIdDeclaration", "Game IDs//Declaration", FUNCTION_DECLARATION),
        role("pdxGameId", "Game IDs//Reference", STATIC_METHOD),
        role("property", "Fields", INSTANCE_FIELD),
        role("enumMember", "Enum values", CONSTANT),
        role("pdxTrigger", "Commands//Trigger", CustomHighlighterColors.CUSTOM_KEYWORD3_ATTRIBUTES),
        role("pdxEffect", "Commands//Effect", KEYWORD),
        role("pdxModifier", "Commands//Modifier", METADATA),
        role("parameter", "Script parameters", PARAMETER),
        role("pdxScopeSlot", "Scopes//Slot", STATIC_METHOD),
        role("pdxScopeLink", "Scopes//Link", INSTANCE_METHOD),
        role("pdxEventTarget", "Scopes//Saved event target", METADATA),
        role("pdxFlag", "Flags", STATIC_FIELD),
        role("pdxScriptedVariable", "Variables//Scripted variable", CONSTANT),
        role("variable", "Variables//Runtime value", LOCAL_VARIABLE),
        role("pdxLocalization", "Localization keys", METADATA)
    );
    private static final Map<String, TextAttributesKey> KEYS = SETTINGS.entrySet().stream()
        .collect(Collectors.toUnmodifiableMap(Map.Entry::getKey, entry -> entry.getValue().getKey()));
    static final List<String> CUSTOM_TYPES = KEYS.keySet().stream().filter(name -> name.startsWith("pdx")).toList();

    private static Map.Entry<String, AttributesDescriptor> role(String name, String label, TextAttributesKey fallback) {
        var key = TextAttributesKey.createTextAttributesKey("PDXTRA." + name, fallback);
        return Map.entry(name, new AttributesDescriptor(label, key));
    }

    static TextAttributesKey key(String type, List<String> modifiers) {
        if (type.equals("pdxGameId") && modifiers.contains("declaration")) return KEYS.get("gameIdDeclaration");
        return KEYS.get(type);
    }

    @Override
    public String getDisplayName() {
        return "PDXtra";
    }

    @Override
    public Icon getIcon() {
        return IconLoader.getIcon("/icons/pdx.svg", SemanticColors.class);
    }

    @Override
    public SyntaxHighlighter getHighlighter() {
        return new PdxHighlighter();
    }

    @Override
    public EditorHighlighter createEditorHighlighter(EditorColorsScheme scheme) {
        return EditorHighlighterFactory.getInstance().createEditorHighlighter(getHighlighter(), scheme);
    }

    @Override
    public AttributesDescriptor[] getAttributeDescriptors() {
        return SETTINGS.values().toArray(AttributesDescriptor[]::new);
    }

    @Override
    public ColorDescriptor[] getColorDescriptors() {
        return ColorDescriptor.EMPTY_ARRAY;
    }

    @Override
    public Map<String, TextAttributesKey> getAdditionalHighlightingTagToDescriptorMap() {
        return KEYS;
    }

    @Override
    public String getDemoText() {
        return """
            <type>namespace</type> = <namespace>echo</namespace>
            @<pdxScriptedVariable>base_cost</pdxScriptedVariable> = 1200
            <type>country_flag</type> = <pdxFlag>heard</pdxFlag>

            <gameIdDeclaration>tech_echo</gameIdDeclaration>: <type>technology</type> = {
                <property>area</property> = <enumMember>physics</enumMember>
                <property>cost</property> = @<pdxScriptedVariable>base_cost</pdxScriptedVariable>
                <property>modifier</property> = { <pdxModifier>country_unity_produces_mult</pdxModifier> = 0.5 }
            }

            scripted_trigger <pdxTrigger>can_listen</pdxTrigger>(<parameter>FLAG</parameter>: <type>country_flag</type>) {
                <pdxTrigger>has_country_flag</pdxTrigger> = $<parameter>FLAG</parameter>$
                <pdxTrigger>has_technology</pdxTrigger> = <pdxGameId>tech_echo</pdxGameId>
            }

            <type>country_event</type> = {
                <property>id</property> = <gameIdDeclaration>echo.1</gameIdDeclaration>
                <property>title</property> = <pdxLocalization>echo_title</pdxLocalization>
                <property>desc</property> = "New signal from $<pdxLocalization>echo_title</pdxLocalization>$"
                <property>trigger</property> = {
                    <pdxTrigger>can_listen</pdxTrigger> = { <parameter>FLAG</parameter> = <pdxFlag>heard</pdxFlag> }
                }
                <property>immediate</property> = {
                    <pdxScopeSlot>ROOT</pdxScopeSlot>.<pdxScopeLink>capital_scope</pdxScopeLink> = {
                        <pdxEffect>save_event_target_as</pdxEffect> = <pdxEventTarget>signal</pdxEventTarget>
                    }
                    <pdxScopeLink>event_target</pdxScopeLink>:<pdxEventTarget>signal</pdxEventTarget> = {
                        <pdxEffect>set_variable</pdxEffect> = { <property>which</property> = <variable>count</variable> <property>value</property> = 1 }
                    }
                }
            }
            """;
    }
}
