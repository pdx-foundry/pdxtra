package pdxtra;

import com.intellij.find.*;
import com.intellij.openapi.application.*;
import com.intellij.openapi.command.WriteCommandAction;
import com.intellij.openapi.editor.*;
import com.intellij.openapi.fileEditor.*;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.progress.EmptyProgressIndicator;
import com.intellij.openapi.progress.ProgressManager;
import com.intellij.openapi.startup.StartupActivity;
import com.intellij.openapi.vfs.*;
import com.intellij.platform.lsp.impl.features.workspaceSymbol.LspGoToSymbolContributor;
import com.intellij.util.indexing.FindSymbolParameters;
import com.intellij.openapi.editor.actions.CopyAction;
import java.awt.datatransfer.DataFlavor;
import java.util.ArrayList;
import com.intellij.platform.lsp.util.Lsp4jUtilKt;
import java.nio.file.*;
import java.util.List;
import javax.swing.Timer;
import org.eclipse.lsp4j.CompletionParams;
import org.eclipse.lsp4j.Position;
import org.eclipse.lsp4j.HoverParams;

/** Runs only in a disposable IDEA profile with the real client and server. */
public final class NavigationProbe implements StartupActivity.DumbAware {
    private final Path run = Path.of(System.getProperty("probe.run"));
    private final Path game = run.resolve("game/common/technology/game.txt");
    private final boolean plain = Boolean.getBoolean("probe.plain");
    private final Timer timer = new Timer(250, null);
    private Project project;
    private VirtualFile source;
    private enum Phase { EDIT, HINTS, PLAIN_HINTS, HIDDEN, COMPLETE, LOOKUP, INSPECT, REOPEN, VERIFY, RENAME }
    private Phase phase = Phase.EDIT;
    private ReadOnlyTab tab;
    private Navigation.Target partner;

    @Override
    public void runActivity(Project project) {
        if (!run.resolve("mod").equals(Path.of(project.getBasePath()))) return;
        this.project = project;
        timer.addActionListener(event -> ApplicationManager.getApplication().invokeLater(() -> {
            if (!timer.isRunning() || !Files.exists(run.resolve("exercise")) || project.isDisposed()) return;
            try {
                tick();
            } catch (Throwable error) {
                fail(error);
            }
        }));
        timer.start();
    }

    private void tick() throws Exception {
        var workspace = project.getService(Workspace.class);
        Files.writeString(run.resolve("status"), phase + " " + workspace.status);
        if (!workspace.status.startsWith("Full")) return;
        if (Files.exists(run.resolve("expected.json"))) {
            features(workspace);
            return;
        }
        source = file("src/mod.pdx");
        if (Navigation.client(project, source) == null) return;
        if (phase == Phase.RENAME) {
            rename();
            return;
        }
        if (phase == Phase.EDIT) {
            require(!workspace.scopeHints && hints(source, 0), "Hints enabled by default");
            if (plain) require(hints(file("events/legacy.txt"), 0), "Plain hints enabled by default");
            WriteCommandAction.runWriteCommandAction(project, () -> document(source).insertString(0, "# unsaved 🌍\n"));
            if (plain) {
                var loc = document(file("localisation/test_l_english.yml"));
                require(loc.getText().startsWith("l_english:"), loc);
                WriteCommandAction.runWriteCommandAction(project, () -> loc.setText(loc.getText().replace("Échos 🌍", "Unsaved $key$")));
            } else {
                var event = document(file("events/legacy.txt"));
                WriteCommandAction.runWriteCommandAction(project, () -> event.insertString(0, "# not synced\n"));
            }
            workspace.setScopeHints(true);
            FileEditorManager.getInstance(project).openFile(source, true);
            phase = Phase.HINTS;
            return;
        }
        if (phase == Phase.HINTS || phase == Phase.PLAIN_HINTS) {
            var event = file("events/legacy.txt");
            if (!hints(phase == Phase.HINTS ? source : event, 1)) return;
            if (plain && phase == Phase.HINTS) {
                FileEditorManager.getInstance(project).openFile(event, true);
                phase = Phase.PLAIN_HINTS;
                return;
            }
            workspace.setScopeHints(false);
            phase = Phase.HIDDEN;
            return;
        }
        if (phase == Phase.HIDDEN) {
            if (!hints(plain ? file("events/legacy.txt") : source, 0)) return;
            phase = Phase.COMPLETE;
            return;
        }
        if (phase == Phase.COMPLETE) {
            timer.stop();
            ApplicationManager.getApplication().executeOnPooledThread(() -> {
                try {
                    var edit = ReadAction.compute(() -> {
                        hover(source, "set_country_flag", "Current scope: country");
                        hover(source, "title_key", plain ? "Unsaved" : "Échos 🌍");
                        var client = Navigation.client(project, source);
                        for (var name : List.of("is_inside_nebula", "save_event_target_as")) {
                            var request = new CompletionParams(client.getDocumentIdentifier(source), at(source, name, false));
                            var items = client.sendRequestSync(10000, server -> server.getTextDocumentService().completion(request));
                            var labels = items.getLeft().stream().map(item -> item.getLabel()).toList();
                            var other = name.equals("is_inside_nebula") ? "save_event_target_as" : "is_inside_nebula";
                            require(labels.contains(name) && !labels.contains(other) && !labels.contains("set_country_flag"), name);
                        }
                        var params = new CompletionParams(client.getDocumentIdentifier(source), at(source, "game_te", false));
                        var result = client.sendRequestSync(10000, server -> server.getTextDocumentService().completion(params));
                        return result.getLeft().stream().filter(item -> item.getLabel().equals("game_tech") &&
                            item.getDetail().equals("technology")).findFirst().orElseThrow().getTextEdit().getLeft();
                    });
                    ApplicationManager.getApplication().invokeLater(() -> {
                        var doc = document(source);
                        int start = Lsp4jUtilKt.getOffsetInDocument(doc, edit.getRange().getStart());
                        int end = Lsp4jUtilKt.getOffsetInDocument(doc, edit.getRange().getEnd());
                        WriteCommandAction.runWriteCommandAction(project, () -> doc.replaceString(start, end, edit.getNewText()));
                        if (plain) {
                            var loc = document(file("localisation/test_l_english.yml"));
                            WriteCommandAction.runWriteCommandAction(project, () -> loc.setText(loc.getText().replace("Unsaved $key$", "Échos 🌍")));
                        }
                        phase = Phase.LOOKUP;
                        timer.start();
                    });
                } catch (Throwable error) {
                    fail(error);
                }
            });
            return;
        }
        if (phase == Phase.LOOKUP || phase == Phase.REOPEN) {
            timer.stop();
            ApplicationManager.getApplication().executeOnPooledThread(() -> {
                try {
                    var target = ProgressManager.getInstance().runProcess(
                        () -> ReadAction.compute(this::checkTargets), new EmptyProgressIndicator());
                    ApplicationManager.getApplication().invokeLater(() -> {
                        if (phase == Phase.LOOKUP) {
                            partner.open(project);
                            var editors = FileEditorManager.getInstance(project);
                            var selected = editors.getSelectedTextEditor();
                            require(selected != null && selected.getVirtualFile() == partner.file(), partner);
                            editors.closeFile(partner.file());
                        }
                        target.open(project);
                        tab = (ReadOnlyTab) target.file();
                        phase = phase == Phase.LOOKUP ? Phase.INSPECT : Phase.VERIFY;
                        timer.start();
                    });
                } catch (Throwable error) {
                    fail(error);
                }
            });
            return;
        }
        var editors = FileEditorManager.getInstance(project);
        var editor = ((TextEditor) editors.getEditors(tab)[0]).getEditor();
        var doc = editor.getDocument();
        var token = editor.getHighlighter().createIterator(editor.getCaretModel().getOffset());
        if (token.atEnd() || !token.getTokenType().toString().contains("source.pdxtra")) return;
        require(!tab.isWritable() && !doc.isWritable() && !tab.isInLocalFileSystem(), tab);
        var find = new FindModel();
        find.setStringToFind("game_tech");
        var match = FindManager.getInstance(project).findString(doc.getText(), 0, find);
        require(match.isStringFound() && match.getStartOffset() == editor.getCaretModel().getOffset(), match);
        editor.getSelectionModel().setSelection(match.getStartOffset(), match.getEndOffset());
        var copied = CopyAction.getSelection(editor).getTransferData(DataFlavor.stringFlavor);
        require("game_tech".equals(copied), copied);
        try {
            WriteCommandAction.runWriteCommandAction(project, () -> doc.insertString(0, "edit"));
            throw new AssertionError("Writable game document");
        } catch (ReadOnlyModificationException expected) {
            FileDocumentManager.getInstance().saveDocument(doc);
        }
        editors.closeFile(tab);
        require(doc.getText().equals(Files.readString(game)), doc.getText());
        if (phase == Phase.INSPECT) {
            require(doc.getText().contains("original"), doc.getText());
            Files.writeString(game, "# replacement\n\n  game_tech = {}");
            phase = Phase.REOPEN;
            workspace.restart();
        } else if (plain) {
            WriteCommandAction.runWriteCommandAction(project, () -> {
                document(source).setText("country_flag = surveyed\nplanet_flag = surveyed\ncountry_flag = taken\n# surveyed");
                document(file("events/legacy.txt")).setText("country_event = { id = test.1 trigger = { has_country_flag = surveyed } }");
            });
            phase = Phase.RENAME;
        } else {
            timer.stop();
            Files.createFile(run.resolve("exercised"));
        }
    }

    private final java.util.Map<String, Object> answers = new java.util.TreeMap<>();
    private enum Feature { START, ORIGINAL, MISSING, RESTORED, CHANGED }
    private Feature feature = Feature.START;

    private void features(Workspace workspace) throws Exception {
        Files.writeString(run.resolve("status"), feature.toString());
        boolean mixed = Files.exists(run.resolve("mod/src/mod.pdx"));
        var tech = file(mixed ? "src/resonance/technologies.pdx" : "common/technology/technologies.txt");
        var caller = file(mixed ? "src/resonance/events.pdx" : "events/caller.txt");
        var event = file("events/legacy.txt");
        var editors = FileEditorManager.getInstance(project);
        if (feature == Feature.START) {
            require(!workspace.scopeHints && hints(caller, 0), "Visible hints at startup");
            editors.openFile(caller, true);
            workspace.setScopeHints(true);
            feature = Feature.ORIGINAL;
            return;
        }
        if (feature == Feature.ORIGINAL && !hints(caller, 1)) return;
        if (feature == Feature.CHANGED && !hints(caller, 1)) return;
        var app = ApplicationManager.getApplication();
        timer.stop();
        app.executeOnPooledThread(() -> {
            try {
                ProgressManager.getInstance().runProcess(() -> ReadAction.run(() -> {
                    var client = Navigation.client(project, event);
                    if (feature == Feature.MISSING) {
                        var targets = new Navigation.Definition().request(client, event, at(event, "tech_resonance", false));
                        require(targets.isEmpty(), targets);
                        return;
                    }
                    if (feature == Feature.RESTORED) {
                        require(definition(event, "tech_resonance").file().equals(tech), tech);
                        return;
                    }
                    if (feature == Feature.ORIGINAL) {
                        checkJump(event, "tech_resonance", tech);
                        checkJump(caller, "legacy.1", event);
                        hover(event, "title_key", "Échos 🌍");
                        hover(caller, "title_key", "Échos 🌍");
                        answers.put("legacy/trigger", completionLabels(event, "has_technology"));
                    }
                    boolean changed = feature == Feature.CHANGED;
                    hover(caller, "owner", "Current scope: " + (changed ? "country" : "colony"));
                    if (!mixed) return;
                    String scope = changed ? "country" : "system";
                    hover(caller, "save_event_target_as", "Current scope: " + scope);
                    for (var name : List.of("save_event_target_as", "is_inside_nebula")) {
                        answers.put(scope + "/" + name, completionLabels(caller, name));
                    }
                }), new EmptyProgressIndicator());
                app.invokeLater(() -> {
                    try {
                        switch (feature) {
                            case ORIGINAL -> {
                                editors.openFile(tech, true);
                                WriteCommandAction.runWriteCommandAction(project, () ->
                                    document(tech).replaceString(0, "tech_resonance".length(), "tech_changed"));
                                feature = Feature.MISSING;
                            }
                            case MISSING -> {
                                com.intellij.openapi.command.undo.UndoManager.getInstance(project).undo(editors.getSelectedEditor(tech));
                                feature = Feature.RESTORED;
                            }
                            case RESTORED -> {
                                editors.openFile(caller, true);
                                var doc = document(caller);
                                var changed = Files.readString(run.resolve("changed.txt")).replace("\r\n", "\n");
                                WriteCommandAction.runWriteCommandAction(project, () -> doc.setText(changed));
                                feature = Feature.CHANGED;
                            }
                            case CHANGED -> {
                                Files.writeString(run.resolve("answers.json"), new com.google.gson.Gson().toJson(answers));
                                Files.createFile(run.resolve("exercised"));
                                return;
                            }
                        }
                        timer.start();
                    } catch (Throwable error) {
                        fail(error);
                    }
                });
            } catch (Throwable error) {
                fail(error);
            }
        });
    }

    private List<String> completionLabels(VirtualFile file, String name) {
        var client = Navigation.client(project, file);
        var params = new CompletionParams(client.getDocumentIdentifier(file), at(file, name, false));
        var items = client.sendRequestSync(10000, server -> server.getTextDocumentService().completion(params));
        return items.getLeft().stream().map(item -> item.getLabel()).sorted().toList();
    }

    private void checkJump(VirtualFile from, String name, VirtualFile to) {
        var target = definition(from, name);
        var start = target.range().getStart();
        require(target.file().equals(to) && start.equals(at(to, name, false)), target);
        answers.put(name, List.of(run.resolve("mod").relativize(to.toNioPath()).toString(), start.getLine(), start.getCharacter()));
        var client = Navigation.client(project, to);
        var uses = new Navigation.References().request(client, to, start);
        require(uses.size() == 1 && uses.getFirst().file().equals(from) &&
            uses.getFirst().range().getStart().equals(at(from, name, false)), uses);
        var outline = new Navigation.Outline().request(client, to, start);
        require(outline.stream().anyMatch(t -> t.range().equals(target.range())), outline);
        require(search(name).stream().anyMatch(s -> s.startsWith(name + " — ")), name);
    }

    private void rename() {
        var event = file("events/legacy.txt");
        var client = Navigation.client(project, source);
        var entry = document(source);
        var use = document(event);
        var before = List.of(entry.getText(), use.getText());
        timer.stop();
        ApplicationManager.getApplication().executeOnPooledThread(() -> {
            try {
                var edit = ReadAction.compute(() -> {
                    org.eclipse.lsp4j.WorkspaceEdit changes = null;
                    for (var file : List.of(source, event)) {
                        var impl = (com.intellij.platform.lsp.impl.LspClientImpl) client;
                        require(impl.supportsRename$intellij_platform_lsp_impl(file), file);
                        require(impl.supportsPrepareRename$intellij_platform_lsp_impl(file), file);
                        var id = client.getDocumentIdentifier(file);
                        var start = at(file, "surveyed", false);
                        var prepare = new org.eclipse.lsp4j.PrepareRenameParams(id, start);
                        var range = client.sendRequestSync(10000, server -> server.getTextDocumentService().prepareRename(prepare));
                        require(range != null && range.getFirst().getStart().equals(start), range);
                        var unsafe = new org.eclipse.lsp4j.RenameParams(id, start, "taken");
                        var refused = client.sendRequestSync(10000, server -> server.getTextDocumentService().rename(unsafe)
                            .handle((result, error) -> result == null && error != null && error.getMessage().contains("already used")));
                        require(Boolean.TRUE.equals(refused), unsafe);
                        require(before.equals(List.of(entry.getText(), use.getText())), "Partial rename");
                        var safe = new org.eclipse.lsp4j.RenameParams(id, start, "explored");
                        var proposed = client.sendRequestSync(10000, server -> server.getTextDocumentService().rename(safe));
                        require(changes == null || changes.equals(proposed), proposed);
                        changes = proposed;
                    }
                    return changes;
                });
                ApplicationManager.getApplication().invokeLater(() -> {
                    try {
                        var changes = edit.getDocumentChanges();
                        require(changes.size() == 2, changes);
                        var second = changes.getLast().getLeft().getTextDocument();
                        int version = second.getVersion();
                        var applier = com.intellij.platform.lsp.impl.util.LspWorkspaceEditApplier.Companion;
                        second.setVersion(version + 1);
                        require(applier.create(client, edit) == null, "Accepted stale edit");
                        require(before.equals(List.of(entry.getText(), use.getText())), "Partial edit");
                        second.setVersion(version);
                        var action = applier.create(client, edit);
                        require(action != null, changes);
                        WriteCommandAction.runWriteCommandAction(project, action::applyWorkspaceEdit);
                        require(entry.getText().equals(before.getFirst().replaceFirst("surveyed", "explored")), entry.getText());
                        require(use.getText().equals(before.getLast().replaceFirst("surveyed", "explored")), use.getText());
                        Files.createFile(run.resolve("exercised"));
                    } catch (Throwable error) {
                        fail(error);
                    }
                });
            } catch (Throwable error) {
                fail(error);
            }
        });
    }

    private boolean hints(VirtualFile file, int expected) {
        var editor = ((TextEditor) FileEditorManager.getInstance(project).getEditors(file)[0]).getEditor();
        var text = editor.getDocument().getText();
        for (var key : List.of("capital_scope = {", "owner = {")) {
            if (key.startsWith("capital_scope") && text.contains("root = {")) key = "root = {";
            int offset = text.indexOf(key) + key.length();
            var hints = editor.getInlayModel().getInlineElementsInRange(offset, offset);
            if (hints.size() != expected) return false;
        }
        return true;
    }

    private Navigation.Target checkTargets() {
        if (phase == Phase.LOOKUP) checkProject();
        var result = definition(source, "game_tech");
        require(result.file() instanceof ReadOnlyTab && result.file() != tab, result);
        return result;
    }

    private void hover(VirtualFile file, String name, String expected) {
        var client = Navigation.client(project, file);
        var start = at(file, name, true);
        var params = new HoverParams(client.getDocumentIdentifier(file), start);
        var result = client.sendRequestSync(10000, server -> server.getTextDocumentService().hover(params));
        require(result != null && result.getContents().getRight().getValue().contains(expected), result);
        require(result.getRange().getStart().equals(start) && result.getRange().getEnd().equals(
            new Position(start.getLine(), start.getCharacter() + name.length())), result);
    }

    private void checkProject() {
        hover(source, "title_key", "Échos 🌍");
        hover(source, "owner", "Current scope: colony");
        var client = Navigation.client(project, source);
        var event = file("events/legacy.txt");
        var gfx = file("interface/probe.gfx");
        var loc = file("localisation/test_l_english.yml");
        for (var file : List.of(event, gfx, loc)) {
            require((Navigation.client(project, file) != null) == plain, file);
        }
        if (plain) {
            hover(event, "title_key", "Échos 🌍");
            hover(event, "owner", "Current scope: colony");
            var tech = definition(event, "tech_resonance");
            require(tech.file().equals(source) && tech.range().getStart().equals(new Position(4, 0)), tech);
            require(definition(gfx, "GFX_base").range().getStart().equals(at(gfx, "GFX_base", false)), gfx);
            require(definition(loc, "key").range().getStart().equals(new Position(1, 1)), loc);
        }
        var declaration = definition(source, "legacy.1");
        checkEvent(declaration, event);
        var uses = new Navigation.References().request(client, source, at(source, "tech_resonance", false));
        require(uses.size() == 1, uses);
        checkEvent(uses.getFirst(), event);
        var providers = new Navigation.Definition().request(client, source, at(source, "shared_tech", false));
        require(providers.size() == 2 && providers.stream().allMatch(t -> t.file() instanceof ReadOnlyTab), providers);
        require(providers.stream().anyMatch(t -> t.toString().contains("/partner/")) &&
            providers.stream().anyMatch(t -> t.toString().contains("/game/")), providers);
        require(providers.stream().map(t -> t.file().getName()).distinct().count() == 2, providers);
        partner = providers.stream().filter(t -> t.file().getPresentableUrl().contains("/partner/")).findFirst().orElseThrow();
        var flags = new Navigation.Definition().request(client, source, at(source, "surveyed", true));
        require(flags.size() == 2, flags);
        var outline = new Navigation.Outline().request(client, source, new Position());
        require(outline.get(0).label().contains("country_flag") && outline.get(1).label().contains("planet_flag"), outline);
        var names = search("surveyed");
        require(names.size() == 3 && names.get(0).contains("country_flag") && names.get(1).contains("planet_flag"), names);
        var legacy = search("legacy.1");
        require(legacy.stream().anyMatch(name -> name.startsWith("legacy.1 — event")), legacy);
        require(!search("GFX_base").isEmpty() && !search("key").isEmpty(), "plain destinations");
    }

    private void checkEvent(Navigation.Target target, VirtualFile event) {
        if (plain) {
            require(target.file().equals(event), target);
        } else {
            require(target.file() instanceof ReadOnlyTab && document(target.file()).getText().startsWith("country_event"), target);
            require(document(event).getText().startsWith("# not synced"), event);
        }
    }

    private List<String> search(String query) {
        var names = new ArrayList<String>();
        new LspGoToSymbolContributor().processElementsWithName(query, item -> {
            names.add(item.getPresentation().getPresentableText());
            return true;
        }, FindSymbolParameters.wrap(query, project, false));
        return names;
    }

    private Navigation.Target definition(VirtualFile file, String name) {
        var results = new Navigation.Definition().request(Navigation.client(project, file), file, at(file, name, true));
        require(results.size() == 1, file + " " + name + " " + results);
        return results.getFirst();
    }

    private Position at(VirtualFile file, String name, boolean last) {
        var doc = document(file);
        var text = doc.getText();
        return Lsp4jUtilKt.getLsp4jPosition(doc, last ? text.lastIndexOf(name) : text.indexOf(name));
    }

    private Document document(VirtualFile file) {
        return FileDocumentManager.getInstance().getDocument(file);
    }

    private VirtualFile file(String name) {
        return LocalFileSystem.getInstance().findFileByNioFile(run.resolve("mod").resolve(name));
    }

    private void require(boolean condition, Object evidence) {
        if (!condition) throw new AssertionError(evidence);
    }

    private void fail(Throwable error) {
        timer.stop();
        error.printStackTrace();
        try {
            Files.writeString(run.resolve("unexpected"), error.toString());
        } catch (Exception ignored) {}
    }
}
