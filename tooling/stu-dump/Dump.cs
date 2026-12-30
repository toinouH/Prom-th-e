// SPDX-License-Identifier: MIT
//! Parcours des fiches, d'un héros à ses graphes.

using DataTool;
using DataTool.Helper;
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
    private const ushort Loadout = 0x09E;
    private const ushort Stat = 0x130;

    public static int Hero(string game, string wanted, string output)
    {
        var build = Open(game);

        ulong found = 0;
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

        Directory.CreateDirectory(output);
        var index = new List<string>();
        var done = new HashSet<ulong>();
        var pending = new Queue<ulong>([found]);
        while (pending.TryDequeue(out var key))
        {
            if (key == 0 || !done.Add(key))
                continue;
            var kind = teResourceGUID.Type(key);
            if (kind is Effects.Effect or Effects.Material or Effects.Texture)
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
                index.Add($"{teResourceGUID.AsString(key)}\t{(cited == null ? "illisible" : "")}");
                foreach (var next in cited ?? [])
                    pending.Enqueue(next);
                continue;
            }
            if (kind is Model)
            {
                var sheet = ModelSheet(key);
                if (sheet != null)
                {
                    var written = new Json();
                    written.Write(sheet);
                    File.WriteAllText(Path.Combine(output, teResourceGUID.AsString(key) + ".json"), written.ToString());
                }
                index.Add($"{teResourceGUID.AsString(key)}\t{(sheet == null ? "illisible" : "STUModel")}");
                continue;
            }
            using var data = STUHelper.OpenSTUSafe(key);
            if (data?.Instances is not [{ } main, ..])
            {
                index.Add($"{teResourceGUID.AsString(key)}\tillisible");
                continue;
            }
            var json = new Json();
            json.Write(main);
            var file = teResourceGUID.AsString(key) + ".json";
            File.WriteAllText(Path.Combine(output, file), json.ToString());
            var label = main is STULoadout loadout ? IO.GetCleanString(loadout.m_name) : null;
            index.Add($"{file}\t{main.GetType().Name}\t{label}");

            foreach (var next in json.Assets)
            {
                // Un graphe crée aussi les entités d'autres héros et des modes de
                // jeu : on ne suit que celles du héros.
                var follow = teResourceGUID.Type(next) switch
                {
                    Graph or Stat => true,
                    Effects.Effect => kind is Graph,
                    Entity => kind is HeroSheet or Entity,
                    Loadout => kind is HeroSheet,
                    Model => kind is Entity,
                    AnimTreeSet => kind is HeroSheet or Entity,
                    AnimTree => kind is AnimTreeSet or AnimTree,
                    AnimAlias => kind is Graph or AnimTreeSet or AnimTree,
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
    private static string? Open(string game)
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
