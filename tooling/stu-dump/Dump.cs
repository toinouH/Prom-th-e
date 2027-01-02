// SPDX-License-Identifier: MIT
//! Parcours des fiches, d'un héros à ses graphes.

using System.Globalization;
using System.Text.RegularExpressions;
using DataTool;
using DataTool.DataModels;
using DataTool.Helper;
using DataTool.SaveLogic.Unlock;
using TACTLib.Client;
using TACTLib.Client.HandlerArgs;
using TACTLib.Core.Product.Tank;
using TankLib;
using TankLib.Chunks;
using TankLib.TACT;
using TankLib.STU.Types;
using Tool = DataTool.Program;

namespace StuDump;

internal static class Dump
{
    // Familles de fiches du jeu.
    private const ushort Entity = 0x003;
    private const ushort Model = 0x00C;
    private const ushort AnimAlias = 0x014;
    private const ushort Graph = 0x01B;
    private const ushort AnimTree = 0x020;
    private const ushort AnimTreeSet = 0x021;
    private const ushort HeroSheet = 0x075;
    // Effets d'un projectile selon ce qu'il touche.
    private const ushort Contact = 0x049;
    private const ushort Loadout = 0x09E;
    private const ushort Stat = 0x130;

    public static int Hero(string game, string wanted, string output, string? skin)
    {
        var build = Open(game);

        // Un robot n'a pas toujours un nom à lui.
        ulong found = Guid(wanted);
        if (found != 0 && !IO.AssetExists(found))
            found = 0;
        var names = new List<string>();
        foreach (var key in Tool.TrackedFiles[HeroSheet].Order())
        {
            var name = STUHelper.GetInstance<STUHero>(key) is { } sheet ? IO.GetCleanString(sheet.m_0EDCE350) : null;
            if (string.IsNullOrWhiteSpace(name))
                continue;
            names.Add(name);
            if (found == 0 && string.Equals(name, wanted, StringComparison.OrdinalIgnoreCase))
                found = key;
        }
        if (found == 0)
        {
            Console.Error.WriteLine($"Héros inconnu : {wanted}. Connus : {string.Join(", ", names.Distinct())}.");
            return 1;
        }

        // Une apparence remplace des fiches par d'autres : effets, sons, modèles.
        IReadOnlyDictionary<ulong, ulong> replaced = new Dictionary<ulong, ulong>();
        if (Guid(skin) is not 0 and var guid)
        {
            // Un mode de jeu en remplace aussi, et n'a pas de nom.
            replaced = SkinTheme.GetReplacements(guid);
            Console.WriteLine($"{skin} : {replaced.Count} fiches remplacées.");
        }
        else if (skin != null)
        {
            var skins = new ProgressionUnlocks(STUHelper.GetInstance<STUHero>(found)!).GetUnlocksOfType(UnlockType.Skin).ToArray();
            var chosen = skins.FirstOrDefault(s => string.Equals(s.Name, skin, StringComparison.OrdinalIgnoreCase));
            if (chosen == null)
            {
                Console.Error.WriteLine($"Apparence inconnue : {skin}. Connues : {string.Join(", ", skins.Select(s => s.Name))}.");
                return 1;
            }
            replaced = SkinTheme.GetReplacements(chosen.SkinThemeGUID);
            Console.WriteLine($"{skin} : {replaced.Count} fiches remplacées.");
        }

        Directory.CreateDirectory(output);
        var index = new List<string>();
        var loadouts = new HashSet<ulong>();
        var own = new HashSet<ulong>();
        var done = new HashSet<ulong>();
        var pending = new Queue<ulong>([found]);
        while (pending.TryDequeue(out var key))
        {
            if (key == 0 || !done.Add(key))
                continue;
            var kind = teResourceGUID.Type(key);
            if (kind is Effects.Effect or Effects.Material or Effects.Texture
                or Effects.AnimationEffect or Effects.Touch or Effects.Animation or Effects.Bank
                or Effects.Recording or Effects.Streamed)
            {
                IReadOnlyList<ulong>? cited = null;
                try
                {
                    cited = Effects.Write(key, output);
                }
                // DataTool a ses propres exceptions ; une fiche ratée n'arrête pas
                // les autres.
                catch (Exception error)
                {
                    Console.Error.WriteLine($"{teResourceGUID.AsString(key)} : {error.Message}");
                }
                index.Add($"{teResourceGUID.AsString(key)}\t{(cited == null ? Refusal(key) : "")}");
                foreach (var next in cited ?? [])
                    pending.Enqueue(next);
                continue;
            }
            if (kind is Model)
            {
                var sheet = ModelSheet(key);
                if (sheet != null)
                {
                    var written = new Json(replaced);
                    written.Write(sheet);
                    File.WriteAllText(Path.Combine(output, teResourceGUID.AsString(key) + ".json"), written.ToString());
                }
                index.Add($"{teResourceGUID.AsString(key)}\t{(sheet == null ? Refusal(key) : "STUModel")}");
                continue;
            }
            using var data = STUHelper.OpenSTUSafe(key);
            if (data?.Instances is not [{ } main, ..])
            {
                index.Add($"{teResourceGUID.AsString(key)}\t{Refusal(key)}");
                continue;
            }
            var json = new Json(replaced);
            json.Write(main);
            var file = teResourceGUID.AsString(key) + ".json";
            File.WriteAllText(Path.Combine(output, file), json.ToString());
            var label = main is STULoadout loadout ? IO.GetCleanString(loadout.m_name) : null;
            index.Add($"{file}\t{main.GetType().Name}\t{label}");

            // Le graphe d'une capacité du héros cite sa fiche ; ce qu'il crée (un
            // projectile) est bien à lui, et ce que ce projectile crée aussi.
            if (kind is HeroSheet)
                loadouts.UnionWith(json.Assets.Where(a => teResourceGUID.Type(a) is Loadout));
            var ability = own.Contains(key) || kind is Graph && json.Assets.Any(loadouts.Contains);
            if (ability)
                own.UnionWith(json.Assets.Where(a => teResourceGUID.Type(a) is Entity || kind is Entity && teResourceGUID.Type(a) is Graph));
            foreach (var next in json.Assets)
            {
                // Un graphe crée aussi les entités d'autres héros et des modes de
                // jeu : on ne suit que celles du héros.
                var follow = teResourceGUID.Type(next) switch
                {
                    Graph or Stat => true,
                    Effects.Effect => kind is Graph or Entity,
                    Contact => kind is Entity || ability,
                    Effects.Touch => kind is Contact,
                    Entity => kind is HeroSheet or Entity || ability,
                    Loadout => kind is HeroSheet,
                    Model => kind is Entity,
                    AnimTreeSet => kind is HeroSheet or Entity,
                    AnimTree => kind is AnimTreeSet or AnimTree,
                    AnimAlias => kind is Graph or AnimTreeSet or AnimTree,
                    Effects.Animation => kind is AnimTreeSet or AnimTree,
                    Effects.Bank or Effects.Recording or Effects.Streamed => kind is Effects.Sound,
                    _ => false,
                };
                if (follow)
                    pending.Enqueue(next);
            }
        }
        File.WriteAllLines(Path.Combine(output, "index.tsv"), index);
        Console.WriteLine($"{index.Count} fiches écrites dans {output} (jeu {build}).");
        return 0;
    }

    /// Toutes les fiches d'une famille, sans suivre ce qu'elles citent.
    public static int Family(string game, string wanted, string output)
    {
        if (!ushort.TryParse(wanted, NumberStyles.HexNumber, null, out var kind))
        {
            Console.Error.WriteLine($"Famille illisible : {wanted}.");
            return 2;
        }
        Open(game);
        if (!Tool.TrackedFiles.TryGetValue(kind, out var keys))
        {
            Console.Error.WriteLine($"Aucune fiche de la famille {wanted}.");
            return 1;
        }
        Directory.CreateDirectory(output);
        var written = 0;
        var refused = new List<string>();
        foreach (var key in keys.Order())
        {
            using var data = STUHelper.OpenSTUSafe(key);
            if (data?.Instances is not [{ } main, ..])
            {
                refused.Add($"{teResourceGUID.AsString(key)}\t{Refusal(key)}");
                continue;
            }
            var json = new Json(new Dictionary<ulong, ulong>());
            json.Write(main);
            File.WriteAllText(Path.Combine(output, teResourceGUID.AsString(key) + ".json"), json.ToString());
            written++;
        }
        File.WriteAllLines(Path.Combine(output, "index.tsv"), refused);
        Console.WriteLine($"{written} fiches écrites dans {output}, {refused.Count} illisibles (index.tsv).");
        return 0;
    }

    /// Les fiches de quelques familles qui citent l'un des identifiants, comme
    /// `01B,003:1BF9.01C,1BFA.01C`. Seules celles trouvées sont écrites. Chacune doit
    /// être lue en entier (ses identifiants sont brouillés dans le fichier) : compter
    /// quelques minutes pour tous les graphes du jeu.
    public static int Citing(string game, string query, string output)
    {
        if (query.Split(':') is not [var families, var names])
        {
            Console.Error.WriteLine($"Recherche illisible : {query}.");
            return 2;
        }
        // `1BF9.01C` s'écrit `000000001BF9.01C` dans une fiche, ou son seul numéro
        // (7161) là où un graphe lit une variable.
        var wanted = names.Split(',').ToDictionary(name => name, name =>
        {
            var number = uint.Parse(name.Split('.')[0], NumberStyles.HexNumber);
            return new Regex($"\"{name.PadLeft(16, '0')}\"|\"m_identifier\": {number}\\b");
        });
        Open(game);
        Directory.CreateDirectory(output);
        var (read, found) = (0, 0);
        using var index = new StreamWriter(Path.Combine(output, "index.tsv")) { AutoFlush = true };
        foreach (var family in families.Split(','))
        {
            if (!Tool.TrackedFiles.TryGetValue(ushort.Parse(family, NumberStyles.HexNumber), out var keys))
                continue;
            Parallel.ForEach(keys.Order(), key =>
            {
                string text;
                try
                {
                    using var data = STUHelper.OpenSTUSafe(key);
                    if (data?.Instances is not [{ } main, ..])
                        return;
                    var json = new Json(new Dictionary<ulong, ulong>());
                    json.Write(main);
                    text = json.ToString();
                }
                // Illisible ou protégée : on passe.
                catch (Exception)
                {
                    return;
                }
                Interlocked.Increment(ref read);
                var cited = wanted.Where(one => one.Value.IsMatch(text));
                var line = string.Join(' ', cited.Select(one => one.Key));
                if (line.Length == 0)
                    return;
                var name = teResourceGUID.AsString(key);
                File.WriteAllText(Path.Combine(output, name + ".json"), text);
                lock (index)
                {
                    found++;
                    index.WriteLine($"{name}\t{line}");
                }
            });
        }
        Console.WriteLine($"{read} fiches lues, {found} écrites dans {output} (index.tsv).");
        return 0;
    }

    /// Identifiant écrit `0x…` ; 0 : c'est un nom.
    private static ulong Guid(string? text) =>
        text?.StartsWith("0x") == true && ulong.TryParse(text[2..], NumberStyles.HexNumber, null, out var guid) ? guid : 0;

    /// Pourquoi une fiche ne s'ouvre pas. Une fiche protégée le reste : l'outil le
    /// dit, et s'arrête là.
    private static string Refusal(ulong key)
    {
        // Citée par une autre fiche, mais pas dans la liste des fichiers du jeu.
        if (!IO.AssetExists(key))
            return "absente";
        try
        {
            using var stream = Tool.TankHandler.OpenFile(key);
            // DataTool ne dit pas pourquoi : sans doute un lot protégé.
            return stream == null ? "refusée" : "illisible";
        }
        catch (Exception error)
        {
            return error.GetType().Name switch
            {
                "BLTEKeyException" => "chiffrée",
                var other => $"illisible ({other})",
            };
        }
    }

    /// Fiche que porte un modèle : ses os, ses points d'attache et les formes de
    /// ses zones touchables. `null` : illisible.
    private static STUModel? ModelSheet(ulong key)
    {
        try
        {
            using var stream = IO.OpenFile(key);
            return stream == null ? null : new teChunkedData(stream, false).GetChunk<teModelChunk_STU>()?.StructuredData;
        }
        // Un modèle raté n'arrête pas les autres fiches.
        catch (Exception error)
        {
            Console.Error.WriteLine($"{teResourceGUID.AsString(key)} : {error.Message}");
            return null;
        }
    }

    /// Ouvre l'installation, en lecture, comme `DataTool.Program.InitStorage`.
    /// Mais sans son fichier de clés, qu'il télécharge à chaque fois : une fiche
    /// protégée reste illisible.
    internal static string? Open(string game)
    {
        Tool.Flags = new ToolFlags { OverwatchDirectory = game };
        LoadHelper.PreLoad();
        Tool.Client = new ClientHandler(game, new ClientCreateArgs
        {
            // Langues de l'installation, et rien depuis le réseau.
            Online = false,
            LoadSupportKeyring = false,
            HandlerArgs = new ClientCreateArgs_Tank { ManifestRegion = Tool.Flags.GetManifestRegion() },
        });
        LoadHelper.PostLoad(Tool.Client);
        Tool.TankHandler = Tool.Client.ProductHandler as ProductHandler_Tank
            ?? throw new InvalidDataException($"{game} n'est pas une installation d'Overwatch.");
        Tool.InitTrackedFiles();
        return Tool.Client.InstallationInfo.Values.GetValueOrDefault("Version");
    }
}
