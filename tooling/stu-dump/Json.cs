// SPDX-License-Identifier: MIT
//! Une fiche du jeu (STU) en JSON, avec les noms de champs que connaît DataTool.

using System.Collections;
using System.Reflection;
using System.Runtime.Serialization;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using DataTool.Helper;
using TankLib;
using TankLib.STU;

namespace StuDump;

/// Les nœuds d'un graphe se renvoient les uns aux autres : chaque fiche porte
/// un `$id`, et n'est écrite qu'une fois ; ensuite, seulement `$ref`.
internal sealed class Json
{
    private const ushort DisplayText = 0x07C;

    private readonly MemoryStream _bytes = new();
    private readonly Utf8JsonWriter _out;
    private readonly Dictionary<object, int> _seen = new(ReferenceEqualityComparer.Instance);

    private readonly IReadOnlyDictionary<ulong, ulong> _replaced;

    /// Fiches citées, telles que l'apparence choisie les remplace.
    public List<ulong> Assets { get; } = [];

    public Json(IReadOnlyDictionary<ulong, ulong> replaced)
    {
        _replaced = replaced;
        var options = new JsonWriterOptions
        {
            Indented = true,
            MaxDepth = 0x10000,
            Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        };
        _out = new Utf8JsonWriter(_bytes, options);
    }

    public override string ToString()
    {
        _out.Flush();
        return Encoding.UTF8.GetString(_bytes.ToArray());
    }

    public void Write(object? value)
    {
        switch (value)
        {
            case null: _out.WriteNullValue(); break;
            case string text: _out.WriteStringValue(text); break;
            case teString text: _out.WriteStringValue(text.Value); break;
            case bool flag: _out.WriteBooleanValue(flag); break;
            case float number when float.IsFinite(number): _out.WriteNumberValue(number); break;
            case double number when double.IsFinite(number): _out.WriteNumberValue(number); break;
            case float or double: _out.WriteStringValue(value.ToString()); break;
            case byte or sbyte or short or ushort or int or uint or long: _out.WriteNumberValue(Convert.ToInt64(value)); break;
            // Au-delà de 2^53, un lecteur JSON arrondirait.
            case ulong number: _out.WriteStringValue($"0x{number:X}"); break;
            case Enum or Guid: _out.WriteStringValue(value.ToString()); break;
            case teResourceGUID asset: Asset(asset.GUID); break;
            case IDictionary map: Map(map); break;
            case IEnumerable list: List(list); break;
            default:
                if (value.GetType() is { IsGenericType: true } type
                    && type.GetGenericTypeDefinition() == typeof(teStructuredDataAssetRef<>))
                    Asset(((teResourceGUID)type.GetField("GUID")!.GetValue(value)!).GUID);
                else
                    Fields(value);
                break;
        }
    }

    private void Asset(ulong asset)
    {
        if (asset == 0)
        {
            _out.WriteNullValue();
            return;
        }
        asset = _replaced.GetValueOrDefault(asset, asset);
        Assets.Add(asset);
        var name = teResourceGUID.AsString(asset);
        // Texte affiché par le jeu : le lire évite d'avoir à le chercher.
        var text = teResourceGUID.Type(asset) == DisplayText ? IO.GetCleanString(asset) : null;
        _out.WriteStringValue(text is null ? name : $"{name} {text}");
    }

    private void List(IEnumerable list)
    {
        _out.WriteStartArray();
        foreach (var item in list)
            Write(item);
        _out.WriteEndArray();
    }

    private void Map(IDictionary map)
    {
        _out.WriteStartObject();
        foreach (DictionaryEntry entry in map)
        {
            _out.WritePropertyName(entry.Key is ulong key ? $"0x{key:X}" : entry.Key.ToString()!);
            Write(entry.Value);
        }
        _out.WriteEndObject();
    }

    private void Fields(object value)
    {
        var type = value.GetType();
        _out.WriteStartObject();
        if (!type.IsValueType)
        {
            if (_seen.TryGetValue(value, out var id))
            {
                _out.WriteNumber("$ref", id);
                _out.WriteEndObject();
                return;
            }
            _seen.Add(value, _seen.Count);
            _out.WriteString("$type", type.Name);
            _out.WriteNumber("$id", _seen.Count - 1);
        }
        foreach (var field in type.GetFields(BindingFlags.Public | BindingFlags.Instance))
        {
            if (field.IsDefined(typeof(IgnoreDataMemberAttribute)))
                continue;
            var inner = field.GetValue(value);
            if (inner is null or ICollection { Count: 0 })
                continue;
            _out.WritePropertyName(field.Name);
            Write(inner);
        }
        _out.WriteEndObject();
    }
}
