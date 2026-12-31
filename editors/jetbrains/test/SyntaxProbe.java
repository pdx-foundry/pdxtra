package pdxtra;

import com.google.gson.JsonParser;
import com.intellij.lang.ASTNode;
import com.intellij.lang.Language;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.application.ReadAction;
import com.intellij.openapi.command.WriteCommandAction;
import com.intellij.psi.codeStyle.CodeStyleManager;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.startup.StartupActivity;
import com.intellij.psi.PsiFile;
import com.intellij.psi.PsiFileFactory;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/** Compare the IDE's actual PSI with the workspace compiler, without starting a server. */
public final class SyntaxProbe implements StartupActivity.DumbAware {
    private final Path run = Path.of(System.getProperty("probe.run"));

    @Override
    public void runActivity(Project project) {
        if (!run.resolve("mod").equals(Path.of(project.getBasePath()))) return;
        ApplicationManager.getApplication().executeOnPooledThread(() -> {
            try {
                var rows = Files.readAllLines(run.resolve("syntax.jsonl"));
                var errors = new ArrayList<String>();
                int counter = 0;
                for (var row : rows) {
                    var example = JsonParser.parseString(row).getAsJsonObject();
                    var file = ReadAction.compute(() -> compare(project, example, errors));
                    if (!example.get("valid").getAsBoolean()) continue;
                    var result = WriteCommandAction.writeCommandAction(project)
                        .compute(() -> reformat(file));
                    var extension = file.getLanguage() == PdxLanguage.INSTANCE ? "pdx" : "txt";
                    Files.writeString(run.resolve("formatted/%04d.%s".formatted(counter++, extension)), result);
                }
                ReadAction.run(() -> checkIncompleteFiles(project));
                if (!errors.isEmpty()) throw new AssertionError(String.join("\n", errors));
                Files.writeString(run.resolve("status"), "Matched " + rows.size() + " compiler trees");
                Files.createFile(run.resolve("exercised"));
            } catch (Throwable e) {
                e.printStackTrace();
                try {
                    Files.writeString(run.resolve("unexpected"), e.toString());
                } catch (java.io.IOException error) {
                    error.printStackTrace();
                }
            }
        });
    }

    private static void checkIncompleteFiles(Project project) {
        String declaration = "scripted_trigger check<planet, from: system>(A: effect<country | planet>, B?: float = 3) { from as country = {} }";
        String next = "\nnext: technology = { tier = 1 }";
        for (int i = 0; i <= declaration.length(); i++) {
            String prefix = declaration.substring(0, i);
            parse(project, PdxLanguage.INSTANCE, prefix);
            parse(project, PdxLanguage.INSTANCE, prefix + next);
        }
        for (String input : List.of("a = \"quoted\n", "a = @\\[3 +", "[[!", "[[!X] a = { X ]",
                "a = { # }\nfoo =", "}}} {{ [[ [[ []", "{".repeat(1000) + "}".repeat(1000))) {
            parse(project, PdxLanguage.INSTANCE, input);
        }
    }

    private static String reformat(PsiFile file) {
        var formatter = CodeStyleManager.getInstance(file.getProject());
        formatter.reformat(file);
        var result = file.getText();
        formatter.reformat(file);
        if (!result.equals(file.getText())) {
            throw new AssertionError("Changed on second format: " + result + " → " + file.getText());
        }
        return result;
    }

    private static PsiFile compare(Project project, com.google.gson.JsonObject example, List<String> errors) {
        String path = example.get("file").getAsString();
        String source = example.get("text").getAsString();
        var language = path.endsWith(".pdx") ? PdxLanguage.INSTANCE : PdxLanguage.Game.INSTANCE;
        var file = parse(project, language, source);
        var expected = new ArrayList<String>();
        for (var node : example.getAsJsonArray("nodes")) {
            var parts = node.getAsJsonArray();
            var name = parts.get(0).getAsString();
            if (!name.startsWith("Missing")) {
                expected.add(name + " " + parts.get(1) + ".." + parts.get(2));
            }
        }
        var actual = new ArrayList<String>();
        collect(file.getNode(), actual);
        if (!expected.equals(actual)) {
            int i = 0;
            while (i < Math.min(expected.size(), actual.size()) && expected.get(i).equals(actual.get(i))) i++;
            errors.add(path + " node " + i + " compiler " + window(expected, i) + " IDEA " + window(actual, i));
        }
        return file;
    }

    private static PsiFile parse(Project project, Language language, String source) {
        var lexer = new PdxLexer();
        var incremental = new PdxLexer();
        lexer.start(source);
        while (lexer.getTokenType() != null) {
            int offset = lexer.getTokenStart();
            incremental.start(source, offset, source.length(), lexer.getState());
            if (incremental.getTokenType() != lexer.getTokenType() || incremental.getTokenEnd() != lexer.getTokenEnd()
                    || lexer.getTokenEnd() <= offset) throw new AssertionError("Cannot restart lexer at " + offset);
            lexer.advance();
        }
        var file = PsiFileFactory.getInstance(project).createFileFromText("sample.pdx", language, source);
        if (file.getLanguage() != language || !file.getNode().getText().equals(source)) {
            throw new AssertionError("Lossy or wrong-language parse: " + source);
        }
        return file;
    }

    private static List<String> window(List<String> items, int at) {
        return items.subList(at, Math.min(items.size(), at + 4));
    }

    private static void collect(ASTNode node, List<String> items) {
        for (var child = node.getFirstChildNode(); child != null; child = child.getTreeNext()) {
            if (child.getFirstChildNode() == null && child.getElementType() != PdxParser.RAW_REGION
                    && child.getElementType() != PdxParser.INCOMPLETE) continue;
            var range = child.getTextRange();
            items.add(child.getElementType() + " " + range.getStartOffset() + ".." + range.getEndOffset());
            collect(child, items);
        }
    }
}
