// SPDX-License-Identifier: MIT
//! Entités posées sur une carte, avec leurs réglages : robots, points
//! d'apparition, kits de soins.

using System.Globalization;
using DataTool.Helper;
using TankLib;
using TankLib.Math;
using TankLib.STU.Types;
using Maps = DataTool.SaveLogic.Map;
using Tool = DataTool.Program;

namespace StuDump;

internal static class Placed
{
    private const ushort MapSheet = 0x09F;

    // Écrits tels quels : ces noms sont ceux du JSON.
    private sealed class Variant
    {
        public string? name;
        public Placement[] entities = [];
    }

    private sealed class Placement
    {
        public teResourceGUID entity;
        public teResourceGUID identifier;
        public teVec3 position;
        public teQuat rotation;
        public STUComponentInstanceData[] settings = [];
    }

    public static int Map(string game, string wanted, string output)
    {
        var build = Dump.Open(game);
        ulong chosen = 0;
        var names = new List<string>();
        foreach (var key in Tool.TrackedFiles[MapSheet].Order())
        {
            var name = STUHelper.GetInstance<STUMapHeader>(key) is { } sheet ? IO.GetCleanString(sheet.m_displayName) : null;
            var number = teResourceGUID.Index(key).ToString("X", CultureInfo.InvariantCulture);
            names.Add($"{number} {name}");
            if (chosen == 0 && (string.Equals(name, wanted, StringComparison.OrdinalIgnoreCase)
                || string.Equals(number, wanted, StringComparison.OrdinalIgnoreCase)))
                chosen = key;
        }
        if (chosen == 0)
        {
            Console.Error.WriteLine($"Carte inconnue : {wanted}. Connues : {string.Join(", ", names)}.");
            return 1;
        }
        Directory.CreateDirectory(output);
        var map = STUHelper.GetInstance<STUMapHeader>(chosen)!;
        for (var i = 0; i < map.m_D97BC44F.Length; i++)
        {
            // Une carte a une variante par mode de jeu.
            var data = Maps.GetPlaceableData(map, map.m_78715D57[i].m_BF231F12, Enums.teMAP_PLACEABLE_TYPE.ENTITY);
            if (data == null)
                continue;
            var found = data.Placeables.OfType<teMapPlaceableEntity>().Select(entity => new Placement
            {
                entity = entity.Header.EntityDefinition,
                identifier = entity.Header.Identifier1,
                position = entity.Header.Translation,
                rotation = entity.Header.Rotation,
                settings = entity.InstanceData ?? [],
            }).ToArray();
            var variant = Maps.GetVariantName(map.m_D97BC44F[i], map.m_78715D57[i]);
            var json = new Json(new Dictionary<ulong, ulong>());
            json.Write(new Variant { name = variant, entities = found });
            File.WriteAllText(Path.Combine(output, $"{i}.json"), json.ToString());
            Console.WriteLine($"{i} {variant} : {found.Length} entités.");
        }
        Console.WriteLine($"Écrit dans {output} (jeu {build}).");
        return 0;
    }
}
