// SPDX-License-Identifier: MIT
//! Effets (`.00D`), leurs matériaux et leurs textures.
//!
//! Un effet est un arbre de blocs étiquetés. DataTool n'en lit que quelques-uns :
//! tous sont écrits tels quels, en hexadécimal, et l'importeur les interprète.

using System.Buffers.Binary;
using System.Text;
using System.Text.Json;
using DataTool.Helper;
using TankLib;

namespace StuDump;

internal static class Effects
{
    public const ushort Effect = 0x00D;
    public const ushort Material = 0x008;
    public const ushort Texture = 0x004;

    private const int BlockHeader = 16;

    /// Écrit la fiche `key` et renvoie ce qu'elle cite. `null` : illisible.
    public static IReadOnlyList<ulong>? Write(ulong key, string output)
    {
        using var stream = IO.OpenFile(key);
        if (stream == null)
            return null;
        var path = Path.Combine(output, teResourceGUID.AsString(key));
        return teResourceGUID.Type(key) switch
        {
            Effect => WriteEffect(stream, path + ".json"),
            Material => WriteMaterial(stream, path + ".json"),
            _ => WriteTexture(stream, key, path + ".dds"),
        };
    }

    private static List<ulong> WriteEffect(Stream stream, string path)
    {
        using var memory = new MemoryStream();
        stream.CopyTo(memory);
        var data = memory.ToArray();
        var cited = new List<ulong>();
        using var file = File.Create(path);
        using var json = new Utf8JsonWriter(file, new JsonWriterOptions { Indented = true });
        json.WriteStartObject();
        json.WriteString("$type", "Effect");
        json.WriteStartArray("blocks");
        // Après la magie du fichier et l'étiquette de sa racine.
        WriteBlocks(json, data, BlockHeader, data.Length, cited);
        json.WriteEndArray();
        json.WriteEndObject();
        return cited;
    }

    /// Un bloc : étiquette, taille avec ses enfants, taille sans eux, drapeaux ;
    /// puis ses données, puis ses enfants.
    private static void WriteBlocks(Utf8JsonWriter json, byte[] data, int at, int end, List<ulong> cited)
    {
        while (at + BlockHeader <= end)
        {
            var tag = Encoding.Latin1.GetString([data[at + 3], data[at + 2], data[at + 1], data[at]]);
            var size = BinaryPrimitives.ReadInt32LittleEndian(data.AsSpan(at + 4));
            var own = BinaryPrimitives.ReadInt32LittleEndian(data.AsSpan(at + 8));
            at += BlockHeader;
            if (!tag.All(char.IsAsciiLetterOrDigit) || own < 0 || size < own || size > end - at)
                throw new InvalidDataException($"bloc d'effet inattendu à {at - BlockHeader}");
            json.WriteStartObject();
            json.WriteString("tag", tag);
            if (own > 0)
                json.WriteString("data", Convert.ToHexString(data, at, own));
            for (var word = at; word + 8 <= at + own; word += 8)
            {
                var guid = BinaryPrimitives.ReadUInt64LittleEndian(data.AsSpan(word));
                if (teResourceGUID.Type(guid) is Effect or Material && IO.AssetExists(guid))
                    cited.Add(guid);
            }
            if (size > own)
            {
                json.WriteStartArray("blocks");
                WriteBlocks(json, data, at + own, at + size, cited);
                json.WriteEndArray();
            }
            json.WriteEndObject();
            at += size;
        }
    }

    private static List<ulong> WriteMaterial(Stream stream, string path)
    {
        var material = new teMaterial(stream);
        var cited = new List<ulong>();
        using var file = File.Create(path);
        using var json = new Utf8JsonWriter(file, new JsonWriterOptions { Indented = true });
        json.WriteStartObject();
        json.WriteString("$type", "Material");
        json.WriteString("shaderGroup", teResourceGUID.AsString(material.Header.ShaderGroup));
        json.WriteString("shaderSource", teResourceGUID.AsString(material.Header.ShaderSource));
        using var dataStream = IO.OpenFile(material.Header.MaterialData);
        if (dataStream != null)
        {
            var data = new teMaterialData(dataStream);
            json.WriteStartArray("textures");
            foreach (var texture in data.Textures ?? [])
            {
                json.WriteStartObject();
                json.WriteString("name", texture.NameHash.ToString("X8"));
                json.WriteString("texture", teResourceGUID.AsString(texture.TextureGUID));
                json.WriteNumber("flags", texture.Flags);
                json.WriteEndObject();
                cited.Add(texture.TextureGUID);
            }
            json.WriteEndArray();
            json.WriteStartArray("inputs");
            foreach (var input in data.StaticInputs ?? [])
            {
                json.WriteStartObject();
                foreach (var field in input.Header.GetType().GetFields())
                    json.WriteString(field.Name, Convert.ToUInt64(field.GetValue(input.Header)).ToString("X"));
                json.WriteString("data", Convert.ToHexString(input.Data ?? []));
                json.WriteEndObject();
            }
            json.WriteEndArray();
        }
        json.WriteEndObject();
        return cited;
    }

    private static List<ulong> WriteTexture(Stream stream, ulong key, string path)
    {
        var texture = new teTexture(stream);
        // Le niveau 0 est dans le fichier même ; les plus fins sont à part.
        for (var level = 1u; level < (texture.Payloads?.Length ?? 0); level++)
        {
            using var payload = IO.OpenFile(texture.GetPayloadGUID(key, level));
            if (payload != null)
                texture.LoadPayload(payload, level);
        }
        using var dds = texture.SaveToDDS();
        dds.Position = 0;
        using var file = File.Create(path);
        dds.CopyTo(file);
        return [];
    }
}
