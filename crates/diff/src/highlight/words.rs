//! The words of the languages [`Code`](super::code::Code) reads.

use std::sync::OnceLock;

use super::code::{Before, Lang};

/// What a word of a language is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Word {
    /// With what it says about the word after it.
    Keyword(Before),
    /// A keyword in some places and a name in others, such as TypeScript's `type`.
    Soft(Before),
    Type,
    /// A type only where one can stand, such as TypeScript's `string`.
    SoftType,
    Constant,
}

struct Lists {
    keywords: &'static str,
    soft: &'static str,
    types: &'static str,
    soft_types: &'static str,
    constants: &'static str,
}

const NONE: Lists = Lists {
    keywords: "",
    soft: "",
    types: "",
    soft_types: "",
    constants: "",
};

fn lists(lang: Lang) -> Lists {
    match lang {
        Lang::C => C,
        Lang::Cpp => CPP,
        Lang::CSharp => CSHARP,
        Lang::Dart => DART,
        Lang::Glsl => GLSL,
        Lang::Go => GO,
        Lang::Groovy => GROOVY,
        Lang::Java => JAVA,
        Lang::JavaScript => JAVASCRIPT,
        Lang::Kotlin => KOTLIN,
        Lang::Proto => PROTO,
        Lang::Python => PYTHON,
        Lang::Rust => RUST,
        Lang::Sql => SQL,
        Lang::Swift => SWIFT,
        Lang::Tsx | Lang::TypeScript => TYPESCRIPT,
    }
}

/// What the word after a keyword most likely is.
fn after(lang: Lang, word: &str) -> Before {
    match word {
        "namespace" if lang == Lang::CSharp => Before::Import,
        "def" | "fn" | "fun" | "func" | "function" => Before::Fn,
        "class" | "enum" | "extension" | "impl" | "interface" | "mod" | "module" | "namespace"
        | "new" | "object" | "protocol" | "record" | "struct" | "trait" | "type" | "typealias"
        | "typename" | "union" | "actor" | "mixin" | "message" | "service" => Before::Class,
        "const" | "let" | "mut" | "ref" | "val" | "var" | "static" | "final" => Before::Let,
        "as" | "case" | "extends" | "implements" | "instanceof" | "is" | "keyof" | "readonly"
        | "satisfies" | "throws" | "where" | "with" => Before::Colon,
        // They are values themselves.
        "base" | "cls" | "self" | "super" | "this" => Before::Value,
        "import" | "package" | "using" => Before::Import,
        "from" if lang == Lang::Python => Before::Import,
        _ => Before::Keyword,
    }
}

/// A language's words by their hash.
struct Table {
    /// Empty where there is none. Its length is a power of two.
    slots: Vec<Option<(&'static str, Word)>>,
    longest: usize,
}

fn hash(word: &[u8]) -> usize {
    let mut hash = word.len();
    for &byte in word {
        hash = (hash ^ byte as usize).wrapping_mul(0x9e37_79b1);
    }
    hash ^ (hash >> 15)
}

impl Table {
    fn new(lang: Lang) -> Self {
        let lists = lists(lang);
        let mut words: Vec<(&'static str, Word)> = Vec::new();
        let mut add = |list: &'static str, word: fn(Before) -> Word| {
            words.extend(list.split_whitespace().map(|w| (w, word(after(lang, w)))));
        };
        add(lists.keywords, Word::Keyword);
        add(lists.soft, Word::Soft);
        add(lists.types, |_| Word::Type);
        add(lists.soft_types, |_| Word::SoftType);
        add(lists.constants, |_| Word::Constant);
        let mut slots = vec![None; (words.len() * 3).next_power_of_two().max(1)];
        let mask = slots.len() - 1;
        let mut longest = 0;
        for (word, meaning) in words {
            longest = longest.max(word.len());
            let mut at = hash(word.as_bytes()) & mask;
            while slots[at].is_some_and(|(taken, _)| taken != word) {
                at = (at + 1) & mask;
            }
            // The first list with a word counts.
            slots[at].get_or_insert((word, meaning));
        }
        Self { slots, longest }
    }

    fn get(&self, word: &[u8]) -> Option<Word> {
        if word.len() > self.longest {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut at = hash(word) & mask;
        while let Some((known, meaning)) = self.slots[at] {
            if known.as_bytes() == word {
                return Some(meaning);
            }
            at = (at + 1) & mask;
        }
        None
    }
}

/// What `word` is in `lang`, unless it is a name.
pub(super) fn look_up(lang: Lang, word: &[u8]) -> Option<Word> {
    static TABLES: [OnceLock<Table>; Lang::COUNT] = [const { OnceLock::new() }; Lang::COUNT];
    let table = TABLES[lang as usize].get_or_init(|| Table::new(lang));
    if lang == Lang::Sql {
        let mut lower = [0; 24];
        let lower = lower.get_mut(..word.len())?;
        lower.copy_from_slice(word);
        lower.make_ascii_lowercase();
        return table.get(lower);
    }
    table.get(word)
}

const C: Lists = Lists {
    keywords: "auto break case const constexpr continue default do else enum extern for goto if
        inline register restrict return sizeof static static_assert struct switch thread_local
        typedef typeof union volatile while _Alignas _Alignof _Atomic _Generic _Noreturn
        _Static_assert _Thread_local __attribute__ __asm__ __extension__ __inline __inline__
        __restrict __typeof__ __volatile__ __always_inline __init __exit __user asm noinline",
    types: "bool char double float int long short signed unsigned void _Bool _Complex size_t
        ssize_t ptrdiff_t intptr_t uintptr_t wchar_t FILE s8 s16 s32 s64 u8 u16 u32 u64 __s8
        __s16 __s32 __s64 __u8 __u16 __u32 __u64 __le16 __le32 __le64 __be16 __be32 __be64",
    constants: "NULL true false nullptr __FILE__ __LINE__ __func__",
    ..NONE
};

const CPP: Lists = Lists {
    keywords: "alignas alignof and and_eq asm auto bitand bitor break case catch class co_await
        co_return co_yield compl concept const const_cast consteval constexpr constinit continue
        decltype default delete do dynamic_cast else enum explicit export extern final for friend
        goto if inline mutable namespace new noexcept not not_eq operator or or_eq override private protected
        public register reinterpret_cast requires restrict return sizeof static static_assert
        static_cast struct switch template this thread_local throw try typedef typeid typename
        typeof union using virtual volatile while xor xor_eq __attribute__ __restrict __forceinline
        __declspec",
    soft: "import module",
    types: "bool char char8_t char16_t char32_t double float int long short signed unsigned void
        size_t ssize_t ptrdiff_t intptr_t uintptr_t wchar_t FILE s8 s16 s32 s64 u8 u16 u32 u64
        __s8 __s16 __s32 __s64 __u8 __u16 __u32 __u64 __le16 __le32 __le64 __be16 __be32 __be64",
    constants: "NULL true false nullptr __FILE__ __LINE__ __func__",
    ..NONE
};

const CSHARP: Lists = Lists {
    keywords: "abstract as base break case catch checked class const continue default delegate do
        else enum event explicit extern finally fixed for foreach goto if implicit in interface
        internal is lock namespace new operator out override params private protected public
        readonly ref return sealed sizeof stackalloc static struct switch this throw try typeof
        unchecked unsafe using virtual volatile while async await",
    soft: "add alias and ascending by descending equals extension field file from get global group
        init into join let managed nameof not notnull on or orderby partial record remove required
        scoped select set unmanaged var when where with yield",
    types: "bool byte char decimal double dynamic float int long nint nuint object sbyte short
        string uint ulong ushort void",
    constants: "null true false",
    ..NONE
};

const DART: Lists = Lists {
    keywords: "assert await break case catch class const continue default do else enum extends
        final finally for if in is new rethrow return super switch this throw try var while with",
    soft: "abstract as async base covariant deferred export extension external factory get hide
        implements import interface late library mixin native of on operator part required sealed
        set show static sync typedef when yield",
    types: "bool double dynamic int num void",
    constants: "null true false",
    ..NONE
};

const GLSL: Lists = Lists {
    keywords: "attribute break buffer case centroid coherent const continue default discard do else
        flat for if in inout invariant layout noperspective out patch precise precision readonly
        restrict return sample shared smooth struct subroutine switch uniform varying volatile
        while writeonly highp mediump lowp cbuffer register static technique pass numthreads
        groupshared",
    types: "bool double float half int uint void vec2 vec3 vec4 bvec2 bvec3 bvec4 ivec2 ivec3 ivec4
        uvec2 uvec3 uvec4 dvec2 dvec3 dvec4 mat2 mat3 mat4 mat2x2 mat2x3 mat2x4 mat3x2 mat3x3
        mat3x4 mat4x2 mat4x3 mat4x4 sampler1D sampler2D sampler3D samplerCube sampler2DShadow
        sampler2DArray samplerBuffer image2D image3D float2 float3 float4 float2x2 float3x3
        float4x4 half2 half3 half4 int2 int3 int4 uint2 uint3 uint4 matrix",
    constants: "true false",
    ..NONE
};

const GO: Lists = Lists {
    keywords: "break case chan const continue default defer else fallthrough for func go goto if
        import interface map package range return select struct switch type var",
    types:
        "any bool byte comparable complex64 complex128 error float32 float64 int int8 int16 int32
        int64 rune string uint uint8 uint16 uint32 uint64 uintptr",
    constants: "false iota nil true",
    ..NONE
};

const GROOVY: Lists = Lists {
    keywords: "abstract as assert break case catch class continue def default do else enum extends
        final finally for if implements import in instanceof interface native new package private
        protected public return static strictfp super switch synchronized this throw throws trait
        transient try volatile while",
    soft: "var",
    types: "boolean byte char double float int long short void",
    constants: "null true false",
    ..NONE
};

const JAVA: Lists = Lists {
    keywords: "abstract assert break case catch class const continue default do else enum extends
        final finally for goto if implements import instanceof interface native new package private
        protected public return static strictfp super switch synchronized this throw throws
        transient try volatile while",
    soft: "exports module open opens permits provides record requires sealed to uses var
        when with yield",
    types: "boolean byte char double float int long short void",
    constants: "null true false",
    ..NONE
};

const JAVASCRIPT: Lists = Lists {
    keywords: "await break case catch class const continue debugger default delete do else export
        extends finally for function if import in instanceof let new return super switch this throw
        try typeof var void while with yield enum",
    soft: "as async from get of set static using",
    constants: "false Infinity NaN null true undefined",
    ..NONE
};

const TYPESCRIPT: Lists = Lists {
    keywords: "await break case catch class const continue debugger default delete do else enum
        export extends finally for function if implements import in instanceof interface let new
        private protected public return super switch this throw try typeof var while with yield",
    soft: "abstract accessor as assert asserts async declare from get global infer is keyof module
        namespace of out override readonly satisfies set static type unique using",
    types: "void",
    soft_types: "any bigint boolean never number object string symbol unknown",
    constants: "false Infinity NaN null true undefined",
};

const KOTLIN: Lists = Lists {
    keywords: "as break class continue do else for fun if in interface is object package return
        super this throw try typealias val var when while",
    soft: "abstract actual annotation by catch companion const constructor crossinline data
        dynamic enum expect external final finally get import infix init inline inner internal
        lateinit noinline open operator out override private protected public reified sealed set
        suspend tailrec value vararg where",
    constants: "null true false",
    ..NONE
};

const PROTO: Lists = Lists {
    keywords: "enum extend extensions import message oneof option optional package public repeated
        required reserved returns rpc service stream syntax to weak map group edition",
    types: "bool bytes double fixed32 fixed64 float int32 int64 sfixed32 sfixed64 sint32 sint64
        string uint32 uint64",
    constants: "true false",
    ..NONE
};

const PYTHON: Lists = Lists {
    keywords: "and as assert async await break class continue def del elif else except finally for
        from global if import in is lambda nonlocal not or pass raise return self cls try while
        with yield",
    soft: "case match type",
    types: "bool bytearray bytes complex dict float frozenset int list memoryview object set str
        tuple",
    constants: "Ellipsis False None NotImplemented True __debug__ __file__ __name__",
    ..NONE
};

const RUST: Lists = Lists {
    keywords: "as async await break const continue crate dyn else enum extern fn for if impl in let
        loop match mod move mut pub ref return self static struct super trait type unsafe use where
        while yield",
    soft: "auto default macro raw safe union",
    types: "bool char f16 f32 f64 f128 i8 i16 i32 i64 i128 isize str u8 u16 u32 u64 u128 usize Self",
    constants: "true false",
    ..NONE
};

const SQL: Lists = Lists {
    keywords: "add after all alter analyze and any as asc authorization backup before begin between
        by call cascade case check close cluster collate column comment commit concurrently
        conflict constraint create cross cube current cursor database deallocate declare default
        deferrable deferred delete desc describe distinct do drop each else elsif end engine escape
        except exec execute exists explain extension fetch filter first following for force foreign
        from full function global go grant group having if ignore ilike immediate in index inherits
        inner insert intersect into is isolation join key language last lateral left level like
        limit local lock loop match materialized merge minus natural next no not nothing notnull of
        off offset on only open option or order outer over partition preceding prepare primary
        privileges procedure raise range recursive references refresh reindex release rename
        replace replication restrict return returning returns revoke right role rollback rollup row
        rows savepoint schema security select sequence session set share show similar some start
        table tablespace temp temporary then to top transaction trigger truncate unbounded union
        unique unlogged until update use user using vacuum values view when where while window with
        within without work auto_increment autoincrement generated always stored virtual pragma",
    types:
        "array bigint bigserial binary bit blob bool boolean bytea char character cidr clob date
        datetime datetime2 datetimeoffset dec decimal double enum float inet int integer interval
        json jsonb long longblob longtext mediumint mediumtext money nchar numeric nvarchar
        precision real rowversion serial smallint smallserial text time timestamp timestamptz
        tinyint tinytext uniqueidentifier unsigned uuid varbinary varchar varchar2 varying xml year",
    constants: "null true false current_date current_time current_timestamp current_user unknown",
    ..NONE
};

const SWIFT: Lists = Lists {
    keywords: "actor as associatedtype async await break case catch class continue default defer
        deinit do else enum extension fallthrough fileprivate for func guard if import in init
        inout internal is let nonisolated open operator precedencegroup private protocol public
        repeat rethrows return self static struct subscript super switch throw throws try
        typealias var where while Self",
    soft: "any borrowing consuming convenience didSet dynamic final get indirect infix lazy left
        mutating none nonmutating optional override package postfix prefix required right set some
        unowned weak willSet macro",
    constants: "nil true false",
    ..NONE
};
