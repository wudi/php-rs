//! Extension ownership, declaration order and flags for builtins.

pub(super) static CLASS_ORDER: &[&str] = &[
    "Attribute",
    "ReturnTypeWillChange",
    "AllowDynamicProperties",
    "SensitiveParameter",
    "SensitiveParameterValue",
    "Override",
    "Deprecated",
    "NoDiscard",
    "DelayedTargetValidation",
    "stdClass",
    "Closure",
    "UnitEnum",
    "BackedEnum",
    "Throwable",
    "Exception",
    "ErrorException",
    "Error",
    "CompileError",
    "ParseError",
    "TypeError",
    "ArgumentCountError",
    "ValueError",
    "ArithmeticError",
    "DivisionByZeroError",
    "UnhandledMatchError",
    "RequestParseBodyException",
    "Fiber",
    "FiberError",
    "Generator",
    "ClosedGeneratorException",
    "Traversable",
    "IteratorAggregate",
    "Iterator",
    "ArrayAccess",
    "Serializable",
    "Countable",
    "Stringable",
    "InternalIterator",
    "WeakReference",
    "WeakMap",
    "BcMath\\Number",
    #[cfg(feature = "ext-curl")]
    "CurlHandle",
    #[cfg(feature = "ext-curl")]
    "CurlMultiHandle",
    #[cfg(feature = "ext-curl")]
    "CurlShareHandle",
    #[cfg(feature = "ext-curl")]
    "CurlSharePersistentHandle",
    #[cfg(feature = "ext-curl")]
    "CURLFile",
    #[cfg(feature = "ext-curl")]
    "CURLStringFile",
    "DateTimeInterface",
    "DateTime",
    "DateTimeImmutable",
    "DateTimeZone",
    "DateInterval",
    "DatePeriod",
    "DateError",
    "DateObjectError",
    "DateRangeError",
    "DateException",
    "DateInvalidTimeZoneException",
    "DateInvalidOperationException",
    "DateMalformedStringException",
    "DateMalformedIntervalStringException",
    "DateMalformedPeriodStringException",
    "Dba\\Connection",
    #[cfg(feature = "ext-dom")]
    "DOMDocumentType",
    #[cfg(feature = "ext-dom")]
    "DOMCdataSection",
    #[cfg(feature = "ext-dom")]
    "DOMComment",
    #[cfg(feature = "ext-dom")]
    "DOMParentNode",
    #[cfg(feature = "ext-dom")]
    "DOMChildNode",
    #[cfg(feature = "ext-dom")]
    "DOMNode",
    #[cfg(feature = "ext-dom")]
    "DOMNameSpaceNode",
    #[cfg(feature = "ext-dom")]
    "DOMImplementation",
    #[cfg(feature = "ext-dom")]
    "DOMDocumentFragment",
    #[cfg(feature = "ext-dom")]
    "DOMNodeList",
    #[cfg(feature = "ext-dom")]
    "DOMCharacterData",
    #[cfg(feature = "ext-dom")]
    "DOMAttr",
    #[cfg(feature = "ext-dom")]
    "DOMElement",
    #[cfg(feature = "ext-dom")]
    "DOMDocument",
    #[cfg(feature = "ext-dom")]
    "DOMException",
    #[cfg(feature = "ext-dom")]
    "DOMText",
    #[cfg(feature = "ext-dom")]
    "DOMNamedNodeMap",
    #[cfg(feature = "ext-dom")]
    "DOMEntity",
    #[cfg(feature = "ext-dom")]
    "DOMEntityReference",
    #[cfg(feature = "ext-dom")]
    "DOMNotation",
    #[cfg(feature = "ext-dom")]
    "DOMProcessingInstruction",
    #[cfg(feature = "ext-dom")]
    "DOMXPath",
    #[cfg(feature = "ext-dom")]
    "Dom\\ParentNode",
    #[cfg(feature = "ext-dom")]
    "Dom\\ChildNode",
    #[cfg(feature = "ext-dom")]
    "Dom\\Implementation",
    #[cfg(feature = "ext-dom")]
    "Dom\\Node",
    #[cfg(feature = "ext-dom")]
    "Dom\\NodeList",
    #[cfg(feature = "ext-dom")]
    "Dom\\NamedNodeMap",
    #[cfg(feature = "ext-dom")]
    "Dom\\DtdNamedNodeMap",
    #[cfg(feature = "ext-dom")]
    "Dom\\HTMLCollection",
    #[cfg(feature = "ext-dom")]
    "Dom\\AdjacentPosition",
    #[cfg(feature = "ext-dom")]
    "Dom\\Element",
    #[cfg(feature = "ext-dom")]
    "Dom\\HTMLElement",
    #[cfg(feature = "ext-dom")]
    "Dom\\Attr",
    #[cfg(feature = "ext-dom")]
    "Dom\\CharacterData",
    #[cfg(feature = "ext-dom")]
    "Dom\\Text",
    #[cfg(feature = "ext-dom")]
    "Dom\\CDATASection",
    #[cfg(feature = "ext-dom")]
    "Dom\\ProcessingInstruction",
    #[cfg(feature = "ext-dom")]
    "Dom\\Comment",
    #[cfg(feature = "ext-dom")]
    "Dom\\DocumentType",
    #[cfg(feature = "ext-dom")]
    "Dom\\DocumentFragment",
    #[cfg(feature = "ext-dom")]
    "Dom\\Entity",
    #[cfg(feature = "ext-dom")]
    "Dom\\EntityReference",
    #[cfg(feature = "ext-dom")]
    "Dom\\Notation",
    #[cfg(feature = "ext-dom")]
    "Dom\\Document",
    #[cfg(feature = "ext-dom")]
    "Dom\\HTMLDocument",
    #[cfg(feature = "ext-dom")]
    "Dom\\XMLDocument",
    #[cfg(feature = "ext-dom")]
    "Dom\\TokenList",
    #[cfg(feature = "ext-dom")]
    "Dom\\NamespaceInfo",
    #[cfg(feature = "ext-dom")]
    "Dom\\XPath",
    "FFI",
    "FFI\\CData",
    "FFI\\CType",
    "FFI\\Exception",
    "FFI\\ParserException",
    "finfo",
    "Filter\\FilterException",
    "Filter\\FilterFailedException",
    "FTP\\Connection",
    #[cfg(feature = "ext-gd")]
    "GdImage",
    #[cfg(feature = "ext-gd")]
    "GdFont",
    "GMP",
    "HashContext",
    #[cfg(feature = "ext-intl")]
    "IntlBreakIterator",
    #[cfg(feature = "ext-intl")]
    "IntlRuleBasedBreakIterator",
    #[cfg(feature = "ext-intl")]
    "IntlCodePointBreakIterator",
    #[cfg(feature = "ext-intl")]
    "IntlPartsIterator",
    #[cfg(feature = "ext-intl")]
    "IntlCalendar",
    #[cfg(feature = "ext-intl")]
    "IntlGregorianCalendar",
    #[cfg(feature = "ext-intl")]
    "Collator",
    #[cfg(feature = "ext-intl")]
    "IntlIterator",
    #[cfg(feature = "ext-intl")]
    "UConverter",
    #[cfg(feature = "ext-intl")]
    "IntlDateFormatter",
    #[cfg(feature = "ext-intl")]
    "IntlDatePatternGenerator",
    #[cfg(feature = "ext-intl")]
    "NumberFormatter",
    #[cfg(feature = "ext-intl")]
    "IntlListFormatter",
    #[cfg(feature = "ext-intl")]
    "Locale",
    #[cfg(feature = "ext-intl")]
    "MessageFormatter",
    #[cfg(feature = "ext-intl")]
    "Normalizer",
    #[cfg(feature = "ext-intl")]
    "IntlException",
    #[cfg(feature = "ext-intl")]
    "ResourceBundle",
    #[cfg(feature = "ext-intl")]
    "Spoofchecker",
    #[cfg(feature = "ext-intl")]
    "IntlTimeZone",
    #[cfg(feature = "ext-intl")]
    "Transliterator",
    #[cfg(feature = "ext-intl")]
    "IntlChar",
    "JsonSerializable",
    "JsonException",
    #[cfg(feature = "ext-ldap")]
    "LDAP\\Connection",
    #[cfg(feature = "ext-ldap")]
    "LDAP\\Result",
    #[cfg(feature = "ext-ldap")]
    "LDAP\\ResultEntry",
    #[cfg(feature = "ext-libxml")]
    "LibXMLError",
    #[cfg(feature = "ext-mysqli")]
    "mysqli_driver",
    #[cfg(feature = "ext-mysqli")]
    "mysqli",
    #[cfg(feature = "ext-mysqli")]
    "mysqli_result",
    #[cfg(feature = "ext-mysqli")]
    "mysqli_stmt",
    #[cfg(feature = "ext-mysqli")]
    "mysqli_warning",
    #[cfg(feature = "ext-mysqli")]
    "mysqli_sql_exception",
    #[cfg(feature = "ext-odbc")]
    "Odbc\\Connection",
    #[cfg(feature = "ext-odbc")]
    "Odbc\\Result",
    #[cfg(feature = "ext-openssl")]
    "OpenSSLCertificate",
    #[cfg(feature = "ext-openssl")]
    "OpenSSLCertificateSigningRequest",
    #[cfg(feature = "ext-openssl")]
    "OpenSSLAsymmetricKey",
    "Pcntl\\QosClass",
    #[cfg(feature = "ext-pdo-dblib")]
    "Pdo\\Dblib",
    #[cfg(feature = "ext-pdo-mysql")]
    "Pdo\\Mysql",
    #[cfg(feature = "ext-pdo-odbc")]
    "Pdo\\Odbc",
    "PDOException",
    "PDO",
    "PDOStatement",
    "PDORow",
    #[cfg(feature = "ext-pdo-pgsql")]
    "Pdo\\Pgsql",
    #[cfg(feature = "ext-pdo-pgsql")]
    "PDO_PGSql_Ext",
    #[cfg(feature = "ext-pdo-sqlite")]
    "Pdo\\Sqlite",
    #[cfg(feature = "ext-pgsql")]
    "PgSql\\Connection",
    #[cfg(feature = "ext-pgsql")]
    "PgSql\\Result",
    #[cfg(feature = "ext-pgsql")]
    "PgSql\\Lob",
    "PharException",
    "Phar",
    "PharData",
    "PharFileInfo",
    "Random\\Engine\\Mt19937",
    "Random\\Engine\\PcgOneseq128XslRr64",
    "Random\\Engine\\Xoshiro256StarStar",
    "Random\\Engine\\Secure",
    "Random\\Engine",
    "Random\\CryptoSafeEngine",
    "Random\\Randomizer",
    "Random\\IntervalBoundary",
    "Random\\RandomError",
    "Random\\BrokenRandomEngineError",
    "Random\\RandomException",
    "ReflectionException",
    "Reflection",
    "Reflector",
    "ReflectionFunctionAbstract",
    "ReflectionFunction",
    "ReflectionGenerator",
    "ReflectionMethod",
    "ReflectionClass",
    "ReflectionObject",
    "PropertyHookType",
    "ReflectionProperty",
    "ReflectionClassConstant",
    "ReflectionParameter",
    "ReflectionType",
    "ReflectionNamedType",
    "ReflectionUnionType",
    "ReflectionIntersectionType",
    "ReflectionExtension",
    "ReflectionZendExtension",
    "ReflectionReference",
    "ReflectionAttribute",
    "ReflectionEnum",
    "ReflectionEnumUnitCase",
    "ReflectionEnumBackedCase",
    "ReflectionFiber",
    "ReflectionConstant",
    "SessionHandlerInterface",
    "SessionIdInterface",
    "SessionUpdateTimestampHandlerInterface",
    "SessionHandler",
    "Shmop",
    #[cfg(feature = "ext-simplexml")]
    "SimpleXMLElement",
    #[cfg(feature = "ext-simplexml")]
    "SimpleXMLIterator",
    #[cfg(feature = "ext-snmp")]
    "SNMP",
    #[cfg(feature = "ext-snmp")]
    "SNMPException",
    #[cfg(feature = "ext-soap")]
    "Soap\\Url",
    #[cfg(feature = "ext-soap")]
    "Soap\\Sdl",
    #[cfg(feature = "ext-soap")]
    "SoapParam",
    #[cfg(feature = "ext-soap")]
    "SoapHeader",
    #[cfg(feature = "ext-soap")]
    "SoapFault",
    #[cfg(feature = "ext-soap")]
    "SoapVar",
    #[cfg(feature = "ext-soap")]
    "SoapServer",
    #[cfg(feature = "ext-soap")]
    "SoapClient",
    "Socket",
    "AddressInfo",
    #[cfg(feature = "ext-sodium")]
    "SodiumException",
    "ArrayObject",
    "ArrayIterator",
    "RecursiveArrayIterator",
    "SplFileInfo",
    "DirectoryIterator",
    "FilesystemIterator",
    "RecursiveDirectoryIterator",
    "GlobIterator",
    "SplFileObject",
    "SplTempFileObject",
    "SplDoublyLinkedList",
    "SplQueue",
    "SplStack",
    "LogicException",
    "BadFunctionCallException",
    "BadMethodCallException",
    "DomainException",
    "InvalidArgumentException",
    "LengthException",
    "OutOfRangeException",
    "RuntimeException",
    "OutOfBoundsException",
    "OverflowException",
    "RangeException",
    "UnderflowException",
    "UnexpectedValueException",
    "SplFixedArray",
    "SplPriorityQueue",
    "SplHeap",
    "SplMinHeap",
    "SplMaxHeap",
    "EmptyIterator",
    "CallbackFilterIterator",
    "RecursiveCallbackFilterIterator",
    "RecursiveIterator",
    "RecursiveIteratorIterator",
    "OuterIterator",
    "IteratorIterator",
    "FilterIterator",
    "RecursiveFilterIterator",
    "ParentIterator",
    "SeekableIterator",
    "LimitIterator",
    "CachingIterator",
    "RecursiveCachingIterator",
    "NoRewindIterator",
    "AppendIterator",
    "InfiniteIterator",
    "RegexIterator",
    "RecursiveRegexIterator",
    "RecursiveTreeIterator",
    "SplObserver",
    "SplSubject",
    "SplObjectStorage",
    "MultipleIterator",
    #[cfg(feature = "ext-sqlite3")]
    "SQLite3Exception",
    #[cfg(feature = "ext-sqlite3")]
    "SQLite3",
    #[cfg(feature = "ext-sqlite3")]
    "SQLite3Stmt",
    #[cfg(feature = "ext-sqlite3")]
    "SQLite3Result",
    "__PHP_Incomplete_Class",
    "AssertionError",
    "RoundingMode",
    "Directory",
    "php_user_filter",
    "StreamBucket",
    "SysvMessageQueue",
    "SysvSemaphore",
    "SysvSharedMemory",
    #[cfg(feature = "ext-tidy")]
    "tidy",
    #[cfg(feature = "ext-tidy")]
    "tidyNode",
    "PhpToken",
    "Uri\\UriException",
    "Uri\\UriError",
    "Uri\\InvalidUriException",
    "Uri\\UriComparisonMode",
    "Uri\\Rfc3986\\Uri",
    "Uri\\WhatWg\\InvalidUrlException",
    "Uri\\WhatWg\\UrlValidationErrorType",
    "Uri\\WhatWg\\UrlValidationError",
    "Uri\\WhatWg\\Url",
    #[cfg(feature = "ext-xml")]
    "XMLParser",
    #[cfg(feature = "ext-xmlreader")]
    "XMLReader",
    #[cfg(feature = "ext-xmlwriter")]
    "XMLWriter",
    #[cfg(feature = "ext-xsl")]
    "XSLTProcessor",
    #[cfg(feature = "ext-zip")]
    "ZipArchive",
    #[cfg(feature = "ext-zlib")]
    "InflateContext",
    #[cfg(feature = "ext-zlib")]
    "DeflateContext",
];

pub(super) static CLASS_ALIASES: &[(&str, &str)] = &[
    #[cfg(feature = "ext-dom")]
    ("dom\\domexception", "domexception"),
];

pub(super) static MODULES: &[(&str, &str)] = &[
    #[cfg(feature = "ext-gettext")]
    ("_", "gettext"),
    ("__php_incomplete_class", "standard"),
    ("abs", "standard"),
    ("acos", "standard"),
    ("acosh", "standard"),
    ("addcslashes", "standard"),
    ("addressinfo", "sockets"),
    ("addslashes", "standard"),
    ("allowdynamicproperties", "Core"),
    ("appenditerator", "SPL"),
    ("argumentcounterror", "Core"),
    ("arithmeticerror", "Core"),
    ("array_all", "standard"),
    ("array_any", "standard"),
    ("array_change_key_case", "standard"),
    ("array_chunk", "standard"),
    ("array_column", "standard"),
    ("array_combine", "standard"),
    ("array_count_values", "standard"),
    ("array_diff", "standard"),
    ("array_diff_assoc", "standard"),
    ("array_diff_key", "standard"),
    ("array_diff_uassoc", "standard"),
    ("array_diff_ukey", "standard"),
    ("array_fill", "standard"),
    ("array_fill_keys", "standard"),
    ("array_filter", "standard"),
    ("array_find", "standard"),
    ("array_find_key", "standard"),
    ("array_first", "standard"),
    ("array_flip", "standard"),
    ("array_intersect", "standard"),
    ("array_intersect_assoc", "standard"),
    ("array_intersect_key", "standard"),
    ("array_intersect_uassoc", "standard"),
    ("array_intersect_ukey", "standard"),
    ("array_is_list", "standard"),
    ("array_key_exists", "standard"),
    ("array_key_first", "standard"),
    ("array_key_last", "standard"),
    ("array_keys", "standard"),
    ("array_last", "standard"),
    ("array_map", "standard"),
    ("array_merge", "standard"),
    ("array_merge_recursive", "standard"),
    ("array_multisort", "standard"),
    ("array_pad", "standard"),
    ("array_pop", "standard"),
    ("array_product", "standard"),
    ("array_push", "standard"),
    ("array_rand", "standard"),
    ("array_reduce", "standard"),
    ("array_replace", "standard"),
    ("array_replace_recursive", "standard"),
    ("array_reverse", "standard"),
    ("array_search", "standard"),
    ("array_shift", "standard"),
    ("array_slice", "standard"),
    ("array_splice", "standard"),
    ("array_sum", "standard"),
    ("array_udiff", "standard"),
    ("array_udiff_assoc", "standard"),
    ("array_udiff_uassoc", "standard"),
    ("array_uintersect", "standard"),
    ("array_uintersect_assoc", "standard"),
    ("array_uintersect_uassoc", "standard"),
    ("array_unique", "standard"),
    ("array_unshift", "standard"),
    ("array_values", "standard"),
    ("array_walk", "standard"),
    ("array_walk_recursive", "standard"),
    ("arrayaccess", "Core"),
    ("arrayiterator", "SPL"),
    ("arrayobject", "SPL"),
    ("arsort", "standard"),
    ("asin", "standard"),
    ("asinh", "standard"),
    ("asort", "standard"),
    ("assert", "standard"),
    ("assert_options", "standard"),
    ("assertionerror", "standard"),
    ("atan", "standard"),
    ("atan2", "standard"),
    ("atanh", "standard"),
    ("attribute", "Core"),
    ("backedenum", "Core"),
    ("badfunctioncallexception", "SPL"),
    ("badmethodcallexception", "SPL"),
    ("base64_decode", "standard"),
    ("base64_encode", "standard"),
    ("base_convert", "standard"),
    ("basename", "standard"),
    ("bcadd", "bcmath"),
    ("bcceil", "bcmath"),
    ("bccomp", "bcmath"),
    ("bcdiv", "bcmath"),
    ("bcdivmod", "bcmath"),
    ("bcfloor", "bcmath"),
    ("bcmath\\number", "bcmath"),
    ("bcmod", "bcmath"),
    ("bcmul", "bcmath"),
    ("bcpow", "bcmath"),
    ("bcpowmod", "bcmath"),
    ("bcround", "bcmath"),
    ("bcscale", "bcmath"),
    ("bcsqrt", "bcmath"),
    ("bcsub", "bcmath"),
    ("bin2hex", "standard"),
    #[cfg(feature = "ext-gettext")]
    ("bind_textdomain_codeset", "gettext"),
    ("bindec", "standard"),
    #[cfg(feature = "ext-gettext")]
    ("bindtextdomain", "gettext"),
    ("boolval", "standard"),
    #[cfg(feature = "ext-bz2")]
    ("bzclose", "bz2"),
    #[cfg(feature = "ext-bz2")]
    ("bzcompress", "bz2"),
    #[cfg(feature = "ext-bz2")]
    ("bzdecompress", "bz2"),
    #[cfg(feature = "ext-bz2")]
    ("bzerrno", "bz2"),
    #[cfg(feature = "ext-bz2")]
    ("bzerror", "bz2"),
    #[cfg(feature = "ext-bz2")]
    ("bzerrstr", "bz2"),
    #[cfg(feature = "ext-bz2")]
    ("bzflush", "bz2"),
    #[cfg(feature = "ext-bz2")]
    ("bzopen", "bz2"),
    #[cfg(feature = "ext-bz2")]
    ("bzread", "bz2"),
    #[cfg(feature = "ext-bz2")]
    ("bzwrite", "bz2"),
    ("cachingiterator", "SPL"),
    ("cal_days_in_month", "calendar"),
    ("cal_from_jd", "calendar"),
    ("cal_info", "calendar"),
    ("cal_to_jd", "calendar"),
    ("call_user_func", "standard"),
    ("call_user_func_array", "standard"),
    ("callbackfilteriterator", "SPL"),
    ("ceil", "standard"),
    ("chdir", "standard"),
    ("checkdate", "date"),
    ("checkdnsrr", "standard"),
    ("chgrp", "standard"),
    ("chmod", "standard"),
    ("chop", "standard"),
    ("chown", "standard"),
    ("chr", "standard"),
    ("chroot", "standard"),
    ("chunk_split", "standard"),
    ("class_alias", "Core"),
    ("class_exists", "Core"),
    ("class_implements", "SPL"),
    ("class_parents", "SPL"),
    ("class_uses", "SPL"),
    ("clearstatcache", "standard"),
    ("cli_get_process_title", "standard"),
    ("cli_set_process_title", "standard"),
    ("clone", "Core"),
    ("closedgeneratorexception", "Core"),
    ("closedir", "standard"),
    ("closelog", "standard"),
    ("closure", "Core"),
    #[cfg(feature = "ext-intl")]
    ("collator", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_asort", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_compare", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_create", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_get_attribute", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_get_error_code", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_get_error_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_get_locale", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_get_sort_key", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_get_strength", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_set_attribute", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_set_strength", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_sort", "intl"),
    #[cfg(feature = "ext-intl")]
    ("collator_sort_with_sort_keys", "intl"),
    ("compact", "standard"),
    ("compileerror", "Core"),
    ("config_get_hash", "standard"),
    ("connection_aborted", "standard"),
    ("connection_status", "standard"),
    ("constant", "standard"),
    ("convert_uudecode", "standard"),
    ("convert_uuencode", "standard"),
    ("copy", "standard"),
    ("cos", "standard"),
    ("cosh", "standard"),
    ("count", "standard"),
    ("count_chars", "standard"),
    ("countable", "Core"),
    ("crc32", "standard"),
    ("crypt", "standard"),
    ("ctype_alnum", "ctype"),
    ("ctype_alpha", "ctype"),
    ("ctype_cntrl", "ctype"),
    ("ctype_digit", "ctype"),
    ("ctype_graph", "ctype"),
    ("ctype_lower", "ctype"),
    ("ctype_print", "ctype"),
    ("ctype_punct", "ctype"),
    ("ctype_space", "ctype"),
    ("ctype_upper", "ctype"),
    ("ctype_xdigit", "ctype"),
    #[cfg(feature = "ext-curl")]
    ("curl_close", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_copy_handle", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_errno", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_error", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_escape", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_exec", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_file_create", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_getinfo", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_init", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_add_handle", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_close", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_errno", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_exec", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_get_handles", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_getcontent", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_info_read", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_init", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_remove_handle", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_select", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_setopt", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_multi_strerror", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_pause", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_reset", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_setopt", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_setopt_array", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_share_close", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_share_errno", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_share_init", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_share_init_persistent", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_share_setopt", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_share_strerror", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_strerror", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_unescape", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_upkeep", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curl_version", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curlfile", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curlhandle", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curlmultihandle", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curlsharehandle", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curlsharepersistenthandle", "curl"),
    #[cfg(feature = "ext-curl")]
    ("curlstringfile", "curl"),
    ("current", "standard"),
    ("date", "date"),
    ("date_add", "date"),
    ("date_create", "date"),
    ("date_create_from_format", "date"),
    ("date_create_immutable", "date"),
    ("date_create_immutable_from_format", "date"),
    ("date_date_set", "date"),
    ("date_default_timezone_get", "date"),
    ("date_default_timezone_set", "date"),
    ("date_diff", "date"),
    ("date_format", "date"),
    ("date_get_last_errors", "date"),
    ("date_interval_create_from_date_string", "date"),
    ("date_interval_format", "date"),
    ("date_isodate_set", "date"),
    ("date_modify", "date"),
    ("date_offset_get", "date"),
    ("date_parse", "date"),
    ("date_parse_from_format", "date"),
    ("date_sub", "date"),
    ("date_sun_info", "date"),
    ("date_sunrise", "date"),
    ("date_sunset", "date"),
    ("date_time_set", "date"),
    ("date_timestamp_get", "date"),
    ("date_timestamp_set", "date"),
    ("date_timezone_get", "date"),
    ("date_timezone_set", "date"),
    ("dateerror", "date"),
    ("dateexception", "date"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_create", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_format", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_format_object", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_calendar", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_calendar_object", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_datetype", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_error_code", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_error_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_locale", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_pattern", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_timetype", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_timezone", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_get_timezone_id", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_is_lenient", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_localtime", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_parse", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_set_calendar", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_set_lenient", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_set_pattern", "intl"),
    #[cfg(feature = "ext-intl")]
    ("datefmt_set_timezone", "intl"),
    ("dateinterval", "date"),
    ("dateinvalidoperationexception", "date"),
    ("dateinvalidtimezoneexception", "date"),
    ("datemalformedintervalstringexception", "date"),
    ("datemalformedperiodstringexception", "date"),
    ("datemalformedstringexception", "date"),
    ("dateobjecterror", "date"),
    ("dateperiod", "date"),
    ("daterangeerror", "date"),
    ("datetime", "date"),
    ("datetimeimmutable", "date"),
    ("datetimeinterface", "date"),
    ("datetimezone", "date"),
    ("dba\\connection", "dba"),
    ("dba_close", "dba"),
    ("dba_delete", "dba"),
    ("dba_exists", "dba"),
    ("dba_fetch", "dba"),
    ("dba_firstkey", "dba"),
    ("dba_handlers", "dba"),
    ("dba_insert", "dba"),
    ("dba_key_split", "dba"),
    ("dba_list", "dba"),
    ("dba_nextkey", "dba"),
    ("dba_open", "dba"),
    ("dba_optimize", "dba"),
    ("dba_popen", "dba"),
    ("dba_replace", "dba"),
    ("dba_sync", "dba"),
    #[cfg(feature = "ext-gettext")]
    ("dcgettext", "gettext"),
    #[cfg(feature = "ext-gettext")]
    ("dcngettext", "gettext"),
    ("debug_backtrace", "Core"),
    ("debug_print_backtrace", "Core"),
    ("debug_zval_dump", "standard"),
    ("decbin", "standard"),
    ("dechex", "standard"),
    ("decoct", "standard"),
    ("define", "Core"),
    ("defined", "Core"),
    #[cfg(feature = "ext-zlib")]
    ("deflate_add", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("deflate_init", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("deflatecontext", "zlib"),
    ("deg2rad", "standard"),
    ("delayedtargetvalidation", "Core"),
    ("deprecated", "Core"),
    #[cfg(feature = "ext-gettext")]
    ("dgettext", "gettext"),
    ("die", "Core"),
    ("dir", "standard"),
    ("directory", "standard"),
    ("directoryiterator", "SPL"),
    ("dirname", "standard"),
    ("disk_free_space", "standard"),
    ("disk_total_space", "standard"),
    ("diskfreespace", "standard"),
    ("divisionbyzeroerror", "Core"),
    ("dl", "standard"),
    #[cfg(feature = "ext-gettext")]
    ("dngettext", "gettext"),
    ("dns_check_record", "standard"),
    ("dns_get_mx", "standard"),
    ("dns_get_record", "standard"),
    #[cfg(feature = "ext-dom")]
    ("dom\\adjacentposition", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\attr", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\cdatasection", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\characterdata", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\childnode", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\comment", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documentfragment", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documenttype", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\dtdnamednodemap", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\entity", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\entityreference", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\htmlcollection", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\htmldocument", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\htmlelement", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\implementation", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\import_simplexml", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\namednodemap", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\namespaceinfo", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\nodelist", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\notation", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\parentnode", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\processinginstruction", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\text", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\tokenlist", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\xmldocument", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom\\xpath", "dom"),
    #[cfg(feature = "ext-dom")]
    ("dom_import_simplexml", "dom"),
    ("domainexception", "SPL"),
    #[cfg(feature = "ext-dom")]
    ("domattr", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domcdatasection", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domcharacterdata", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domchildnode", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domcomment", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domdocumentfragment", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domdocumenttype", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domentity", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domentityreference", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domexception", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domimplementation", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domnamednodemap", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domnodelist", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domnotation", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domparentnode", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domprocessinginstruction", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domtext", "dom"),
    #[cfg(feature = "ext-dom")]
    ("domxpath", "dom"),
    ("doubleval", "standard"),
    ("easter_date", "calendar"),
    ("easter_days", "calendar"),
    ("emptyiterator", "SPL"),
    ("end", "standard"),
    ("enum_exists", "Core"),
    ("error", "Core"),
    ("error_clear_last", "standard"),
    ("error_get_last", "standard"),
    ("error_log", "standard"),
    ("error_reporting", "Core"),
    ("errorexception", "Core"),
    ("escapeshellarg", "standard"),
    ("escapeshellcmd", "standard"),
    ("exception", "Core"),
    ("exec", "standard"),
    ("exif_imagetype", "exif"),
    ("exif_read_data", "exif"),
    ("exif_tagname", "exif"),
    ("exif_thumbnail", "exif"),
    ("exit", "Core"),
    ("exp", "standard"),
    ("explode", "standard"),
    ("expm1", "standard"),
    ("extension_loaded", "Core"),
    ("extract", "standard"),
    ("fclose", "standard"),
    ("fdatasync", "standard"),
    ("fdiv", "standard"),
    ("feof", "standard"),
    ("ffi", "ffi"),
    ("ffi\\cdata", "ffi"),
    ("ffi\\ctype", "ffi"),
    ("ffi\\exception", "ffi"),
    ("ffi\\parserexception", "ffi"),
    ("fflush", "standard"),
    ("fgetc", "standard"),
    ("fgetcsv", "standard"),
    ("fgets", "standard"),
    ("fiber", "Core"),
    ("fibererror", "Core"),
    ("file", "standard"),
    ("file_exists", "standard"),
    ("file_get_contents", "standard"),
    ("file_put_contents", "standard"),
    ("fileatime", "standard"),
    ("filectime", "standard"),
    ("filegroup", "standard"),
    ("fileinode", "standard"),
    ("filemtime", "standard"),
    ("fileowner", "standard"),
    ("fileperms", "standard"),
    ("filesize", "standard"),
    ("filesystemiterator", "SPL"),
    ("filetype", "standard"),
    ("filter\\filterexception", "filter"),
    ("filter\\filterfailedexception", "filter"),
    ("filter_has_var", "filter"),
    ("filter_id", "filter"),
    ("filter_input", "filter"),
    ("filter_input_array", "filter"),
    ("filter_list", "filter"),
    ("filter_var", "filter"),
    ("filter_var_array", "filter"),
    ("filteriterator", "SPL"),
    ("finfo", "fileinfo"),
    ("finfo_buffer", "fileinfo"),
    ("finfo_close", "fileinfo"),
    ("finfo_file", "fileinfo"),
    ("finfo_open", "fileinfo"),
    ("finfo_set_flags", "fileinfo"),
    ("floatval", "standard"),
    ("flock", "standard"),
    ("floor", "standard"),
    ("flush", "standard"),
    ("fmod", "standard"),
    ("fnmatch", "standard"),
    ("fopen", "standard"),
    ("forward_static_call", "standard"),
    ("forward_static_call_array", "standard"),
    ("fpassthru", "standard"),
    ("fpow", "standard"),
    ("fprintf", "standard"),
    ("fputcsv", "standard"),
    ("fputs", "standard"),
    ("fread", "standard"),
    ("frenchtojd", "calendar"),
    ("fscanf", "standard"),
    ("fseek", "standard"),
    ("fsockopen", "standard"),
    ("fstat", "standard"),
    ("fsync", "standard"),
    ("ftell", "standard"),
    ("ftok", "standard"),
    ("ftp\\connection", "ftp"),
    ("ftp_alloc", "ftp"),
    ("ftp_append", "ftp"),
    ("ftp_cdup", "ftp"),
    ("ftp_chdir", "ftp"),
    ("ftp_chmod", "ftp"),
    ("ftp_close", "ftp"),
    ("ftp_connect", "ftp"),
    ("ftp_delete", "ftp"),
    ("ftp_exec", "ftp"),
    ("ftp_fget", "ftp"),
    ("ftp_fput", "ftp"),
    ("ftp_get", "ftp"),
    ("ftp_get_option", "ftp"),
    ("ftp_login", "ftp"),
    ("ftp_mdtm", "ftp"),
    ("ftp_mkdir", "ftp"),
    ("ftp_mlsd", "ftp"),
    ("ftp_nb_continue", "ftp"),
    ("ftp_nb_fget", "ftp"),
    ("ftp_nb_fput", "ftp"),
    ("ftp_nb_get", "ftp"),
    ("ftp_nb_put", "ftp"),
    ("ftp_nlist", "ftp"),
    ("ftp_pasv", "ftp"),
    ("ftp_put", "ftp"),
    ("ftp_pwd", "ftp"),
    ("ftp_quit", "ftp"),
    ("ftp_raw", "ftp"),
    ("ftp_rawlist", "ftp"),
    ("ftp_rename", "ftp"),
    ("ftp_rmdir", "ftp"),
    ("ftp_set_option", "ftp"),
    ("ftp_site", "ftp"),
    ("ftp_size", "ftp"),
    ("ftp_ssl_connect", "ftp"),
    ("ftp_systype", "ftp"),
    ("ftruncate", "standard"),
    ("func_get_arg", "Core"),
    ("func_get_args", "Core"),
    ("func_num_args", "Core"),
    ("function_exists", "Core"),
    ("fwrite", "standard"),
    ("gc_collect_cycles", "Core"),
    ("gc_disable", "Core"),
    ("gc_enable", "Core"),
    ("gc_enabled", "Core"),
    ("gc_mem_caches", "Core"),
    ("gc_status", "Core"),
    #[cfg(feature = "ext-gd")]
    ("gd_info", "gd"),
    #[cfg(feature = "ext-gd")]
    ("gdfont", "gd"),
    #[cfg(feature = "ext-gd")]
    ("gdimage", "gd"),
    ("generator", "Core"),
    ("get_browser", "standard"),
    ("get_called_class", "Core"),
    ("get_cfg_var", "standard"),
    ("get_class", "Core"),
    ("get_class_methods", "Core"),
    ("get_class_vars", "Core"),
    ("get_current_user", "standard"),
    ("get_debug_type", "standard"),
    ("get_declared_classes", "Core"),
    ("get_declared_interfaces", "Core"),
    ("get_declared_traits", "Core"),
    ("get_defined_constants", "Core"),
    ("get_defined_functions", "Core"),
    ("get_defined_vars", "Core"),
    ("get_error_handler", "Core"),
    ("get_exception_handler", "Core"),
    ("get_extension_funcs", "Core"),
    ("get_headers", "standard"),
    ("get_html_translation_table", "standard"),
    ("get_include_path", "standard"),
    ("get_included_files", "Core"),
    ("get_loaded_extensions", "Core"),
    ("get_mangled_object_vars", "Core"),
    ("get_meta_tags", "standard"),
    ("get_object_vars", "Core"),
    ("get_parent_class", "Core"),
    ("get_required_files", "Core"),
    ("get_resource_id", "Core"),
    ("get_resource_type", "Core"),
    ("get_resources", "Core"),
    ("getcwd", "standard"),
    ("getdate", "date"),
    ("getenv", "standard"),
    ("gethostbyaddr", "standard"),
    ("gethostbyname", "standard"),
    ("gethostbynamel", "standard"),
    ("gethostname", "standard"),
    ("getimagesize", "standard"),
    ("getimagesizefromstring", "standard"),
    ("getlastmod", "standard"),
    ("getmxrr", "standard"),
    ("getmygid", "standard"),
    ("getmyinode", "standard"),
    ("getmypid", "standard"),
    ("getmyuid", "standard"),
    ("getopt", "standard"),
    ("getprotobyname", "standard"),
    ("getprotobynumber", "standard"),
    ("getrandmax", "random"),
    ("getrusage", "standard"),
    ("getservbyname", "standard"),
    ("getservbyport", "standard"),
    #[cfg(feature = "ext-gettext")]
    ("gettext", "gettext"),
    ("gettimeofday", "standard"),
    ("gettype", "standard"),
    ("glob", "standard"),
    ("globiterator", "SPL"),
    ("gmdate", "date"),
    ("gmmktime", "date"),
    ("gmp", "gmp"),
    ("gmp_abs", "gmp"),
    ("gmp_add", "gmp"),
    ("gmp_and", "gmp"),
    ("gmp_binomial", "gmp"),
    ("gmp_clrbit", "gmp"),
    ("gmp_cmp", "gmp"),
    ("gmp_com", "gmp"),
    ("gmp_div", "gmp"),
    ("gmp_div_q", "gmp"),
    ("gmp_div_qr", "gmp"),
    ("gmp_div_r", "gmp"),
    ("gmp_divexact", "gmp"),
    ("gmp_export", "gmp"),
    ("gmp_fact", "gmp"),
    ("gmp_gcd", "gmp"),
    ("gmp_gcdext", "gmp"),
    ("gmp_hamdist", "gmp"),
    ("gmp_import", "gmp"),
    ("gmp_init", "gmp"),
    ("gmp_intval", "gmp"),
    ("gmp_invert", "gmp"),
    ("gmp_jacobi", "gmp"),
    ("gmp_kronecker", "gmp"),
    ("gmp_lcm", "gmp"),
    ("gmp_legendre", "gmp"),
    ("gmp_mod", "gmp"),
    ("gmp_mul", "gmp"),
    ("gmp_neg", "gmp"),
    ("gmp_nextprime", "gmp"),
    ("gmp_or", "gmp"),
    ("gmp_perfect_power", "gmp"),
    ("gmp_perfect_square", "gmp"),
    ("gmp_popcount", "gmp"),
    ("gmp_pow", "gmp"),
    ("gmp_powm", "gmp"),
    ("gmp_prob_prime", "gmp"),
    ("gmp_random_bits", "gmp"),
    ("gmp_random_range", "gmp"),
    ("gmp_random_seed", "gmp"),
    ("gmp_root", "gmp"),
    ("gmp_rootrem", "gmp"),
    ("gmp_scan0", "gmp"),
    ("gmp_scan1", "gmp"),
    ("gmp_setbit", "gmp"),
    ("gmp_sign", "gmp"),
    ("gmp_sqrt", "gmp"),
    ("gmp_sqrtrem", "gmp"),
    ("gmp_strval", "gmp"),
    ("gmp_sub", "gmp"),
    ("gmp_testbit", "gmp"),
    ("gmp_xor", "gmp"),
    ("gmstrftime", "date"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_extract", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_levenshtein", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_str_split", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_stripos", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_stristr", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_strlen", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_strpos", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_strripos", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_strrpos", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_strstr", "intl"),
    #[cfg(feature = "ext-intl")]
    ("grapheme_substr", "intl"),
    ("gregoriantojd", "calendar"),
    #[cfg(feature = "ext-zlib")]
    ("gzclose", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzcompress", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzdecode", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzdeflate", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzencode", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzeof", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzfile", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzgetc", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzgets", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzinflate", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzopen", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzpassthru", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzputs", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzread", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzrewind", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzseek", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gztell", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzuncompress", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("gzwrite", "zlib"),
    ("hash", "hash"),
    ("hash_algos", "hash"),
    ("hash_copy", "hash"),
    ("hash_equals", "hash"),
    ("hash_file", "hash"),
    ("hash_final", "hash"),
    ("hash_hkdf", "hash"),
    ("hash_hmac", "hash"),
    ("hash_hmac_algos", "hash"),
    ("hash_hmac_file", "hash"),
    ("hash_init", "hash"),
    ("hash_pbkdf2", "hash"),
    ("hash_update", "hash"),
    ("hash_update_file", "hash"),
    ("hash_update_stream", "hash"),
    ("hashcontext", "hash"),
    ("header", "standard"),
    ("header_register_callback", "standard"),
    ("header_remove", "standard"),
    ("headers_list", "standard"),
    ("headers_sent", "standard"),
    ("hebrev", "standard"),
    ("hex2bin", "standard"),
    ("hexdec", "standard"),
    ("highlight_file", "standard"),
    ("highlight_string", "standard"),
    ("hrtime", "standard"),
    ("html_entity_decode", "standard"),
    ("htmlentities", "standard"),
    ("htmlspecialchars", "standard"),
    ("htmlspecialchars_decode", "standard"),
    ("http_build_query", "standard"),
    ("http_clear_last_response_headers", "standard"),
    ("http_get_last_response_headers", "standard"),
    ("http_response_code", "standard"),
    ("hypot", "standard"),
    ("iconv", "iconv"),
    ("iconv_get_encoding", "iconv"),
    ("iconv_mime_decode", "iconv"),
    ("iconv_mime_decode_headers", "iconv"),
    ("iconv_mime_encode", "iconv"),
    ("iconv_set_encoding", "iconv"),
    ("iconv_strlen", "iconv"),
    ("iconv_strpos", "iconv"),
    ("iconv_strrpos", "iconv"),
    ("iconv_substr", "iconv"),
    ("idate", "date"),
    #[cfg(feature = "ext-intl")]
    ("idn_to_ascii", "intl"),
    #[cfg(feature = "ext-intl")]
    ("idn_to_utf8", "intl"),
    ("ignore_user_abort", "standard"),
    ("image_type_to_extension", "standard"),
    ("image_type_to_mime_type", "standard"),
    #[cfg(feature = "ext-gd")]
    ("imageaffine", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageaffinematrixconcat", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageaffinematrixget", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagealphablending", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageantialias", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagearc", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageavif", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagebmp", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagechar", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecharup", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorallocate", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorallocatealpha", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorat", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorclosest", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorclosestalpha", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorclosesthwb", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolordeallocate", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorexact", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorexactalpha", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolormatch", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorresolve", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorresolvealpha", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorset", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorsforindex", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolorstotal", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecolortransparent", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageconvolution", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecopy", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecopymerge", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecopymergegray", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecopyresampled", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecopyresized", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreate", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromavif", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefrombmp", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromgd", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromgd2", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromgd2part", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromgif", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromjpeg", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefrompng", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromstring", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromtga", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromwbmp", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromwebp", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromxbm", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatefromxpm", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecreatetruecolor", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecrop", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagecropauto", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagedashedline", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagedestroy", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageellipse", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefill", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefilledarc", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefilledellipse", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefilledpolygon", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefilledrectangle", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefilltoborder", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefilter", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageflip", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefontheight", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefontwidth", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageftbbox", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagefttext", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagegammacorrect", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagegd", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagegd2", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagegetclip", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagegetinterpolation", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagegif", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagegrabscreen", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagegrabwindow", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageinterlace", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageistruecolor", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagejpeg", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagelayereffect", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageline", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageloadfont", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageopenpolygon", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagepalettecopy", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagepalettetotruecolor", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagepng", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagepolygon", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagerectangle", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imageresolution", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagerotate", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesavealpha", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagescale", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesetbrush", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesetclip", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesetinterpolation", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesetpixel", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesetstyle", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesetthickness", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesettile", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagestring", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagestringup", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesx", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagesy", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagetruecolortopalette", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagettfbbox", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagettftext", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagetypes", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagewbmp", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagewebp", "gd"),
    #[cfg(feature = "ext-gd")]
    ("imagexbm", "gd"),
    ("implode", "standard"),
    ("in_array", "standard"),
    ("inet_ntop", "standard"),
    ("inet_pton", "standard"),
    ("infiniteiterator", "SPL"),
    #[cfg(feature = "ext-zlib")]
    ("inflate_add", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("inflate_get_read_len", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("inflate_get_status", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("inflate_init", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("inflatecontext", "zlib"),
    ("ini_alter", "standard"),
    ("ini_get", "standard"),
    ("ini_get_all", "standard"),
    ("ini_parse_quantity", "standard"),
    ("ini_restore", "standard"),
    ("ini_set", "standard"),
    ("intdiv", "standard"),
    ("interface_exists", "Core"),
    ("internaliterator", "Core"),
    #[cfg(feature = "ext-intl")]
    ("intl_error_name", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intl_get_error_code", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intl_get_error_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intl_is_failure", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlbreakiterator", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_add", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_after", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_before", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_clear", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_create_instance", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_equals", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_field_difference", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_from_date_time", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_actual_maximum", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_actual_minimum", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_available_locales", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_day_of_week_type", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_error_code", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_error_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_first_day_of_week", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_greatest_minimum", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_keyword_values_for_locale", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_least_maximum", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_locale", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_maximum", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_minimal_days_in_first_week", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_minimum", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_now", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_repeated_wall_time_option", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_skipped_wall_time_option", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_time", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_time_zone", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_type", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_get_weekend_transition", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_in_daylight_time", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_is_equivalent_to", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_is_lenient", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_is_set", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_is_weekend", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_roll", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_set", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_set_first_day_of_week", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_set_lenient", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_set_minimal_days_in_first_week", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_set_repeated_wall_time_option", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_set_skipped_wall_time_option", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_set_time", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_set_time_zone", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcal_to_date_time", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcalendar", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlchar", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlcodepointbreakiterator", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intldateformatter", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intldatepatterngenerator", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlexception", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlgregcal_create_instance", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlgregcal_get_gregorian_change", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlgregcal_is_leap_year", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlgregcal_set_gregorian_change", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlgregoriancalendar", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intliterator", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intllistformatter", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlpartsiterator", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intlrulebasedbreakiterator", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltimezone", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_count_equivalent_ids", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_create_default", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_create_enumeration", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_create_time_zone", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_create_time_zone_id_enumeration", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_from_date_time_zone", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_canonical_id", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_display_name", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_dst_savings", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_equivalent_id", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_error_code", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_error_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_gmt", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_iana_id", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_id", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_id_for_windows_id", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_offset", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_raw_offset", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_region", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_tz_data_version", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_unknown", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_get_windows_id", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_has_same_rules", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_to_date_time_zone", "intl"),
    #[cfg(feature = "ext-intl")]
    ("intltz_use_daylight_time", "intl"),
    ("intval", "standard"),
    ("invalidargumentexception", "SPL"),
    ("ip2long", "standard"),
    ("iptcembed", "standard"),
    ("iptcparse", "standard"),
    ("is_a", "Core"),
    ("is_array", "standard"),
    ("is_bool", "standard"),
    ("is_callable", "standard"),
    ("is_countable", "standard"),
    ("is_dir", "standard"),
    ("is_double", "standard"),
    ("is_executable", "standard"),
    ("is_file", "standard"),
    ("is_finite", "standard"),
    ("is_float", "standard"),
    ("is_infinite", "standard"),
    ("is_int", "standard"),
    ("is_integer", "standard"),
    ("is_iterable", "standard"),
    ("is_link", "standard"),
    ("is_long", "standard"),
    ("is_nan", "standard"),
    ("is_null", "standard"),
    ("is_numeric", "standard"),
    ("is_object", "standard"),
    ("is_readable", "standard"),
    ("is_resource", "standard"),
    ("is_scalar", "standard"),
    #[cfg(feature = "ext-soap")]
    ("is_soap_fault", "soap"),
    ("is_string", "standard"),
    ("is_subclass_of", "Core"),
    ("is_uploaded_file", "standard"),
    ("is_writable", "standard"),
    ("is_writeable", "standard"),
    ("iterator", "Core"),
    ("iterator_apply", "SPL"),
    ("iterator_count", "SPL"),
    ("iterator_to_array", "SPL"),
    ("iteratoraggregate", "Core"),
    ("iteratoriterator", "SPL"),
    ("jddayofweek", "calendar"),
    ("jdmonthname", "calendar"),
    ("jdtofrench", "calendar"),
    ("jdtogregorian", "calendar"),
    ("jdtojewish", "calendar"),
    ("jdtojulian", "calendar"),
    ("jdtounix", "calendar"),
    ("jewishtojd", "calendar"),
    ("join", "standard"),
    ("json_decode", "json"),
    ("json_encode", "json"),
    ("json_last_error", "json"),
    ("json_last_error_msg", "json"),
    ("json_validate", "json"),
    ("jsonexception", "json"),
    ("jsonserializable", "json"),
    ("juliantojd", "calendar"),
    ("key", "standard"),
    ("key_exists", "standard"),
    ("krsort", "standard"),
    ("ksort", "standard"),
    ("lcfirst", "standard"),
    ("lcg_value", "random"),
    ("lchgrp", "standard"),
    ("lchown", "standard"),
    #[cfg(feature = "ext-ldap")]
    ("ldap\\connection", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap\\result", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap\\resultentry", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_add", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_add_ext", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_bind", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_bind_ext", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_close", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_compare", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_connect", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_count_entries", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_count_references", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_delete", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_delete_ext", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_dn2ufn", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_err2str", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_errno", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_error", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_escape", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_exop", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_exop_passwd", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_exop_sync", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_exop_whoami", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_explode_dn", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_first_attribute", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_first_entry", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_first_reference", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_free_result", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_get_attributes", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_get_dn", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_get_entries", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_get_option", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_get_values", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_get_values_len", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_list", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_mod_add", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_mod_add_ext", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_mod_del", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_mod_del_ext", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_mod_replace", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_mod_replace_ext", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_modify", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_modify_batch", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_next_attribute", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_next_entry", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_next_reference", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_parse_exop", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_parse_reference", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_parse_result", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_read", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_rename", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_rename_ext", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_sasl_bind", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_search", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_set_option", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_set_rebind_proc", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_start_tls", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("ldap_unbind", "ldap"),
    ("lengthexception", "SPL"),
    ("levenshtein", "standard"),
    #[cfg(feature = "ext-libxml")]
    ("libxml_clear_errors", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("libxml_disable_entity_loader", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("libxml_get_errors", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("libxml_get_external_entity_loader", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("libxml_get_last_error", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("libxml_set_external_entity_loader", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("libxml_set_streams_context", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("libxml_use_internal_errors", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("libxmlerror", "libxml"),
    ("limititerator", "SPL"),
    ("link", "standard"),
    ("linkinfo", "standard"),
    #[cfg(feature = "ext-intl")]
    ("locale", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_accept_from_http", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_add_likely_subtags", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_canonicalize", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_compose", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_filter_matches", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_all_variants", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_default", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_display_language", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_display_name", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_display_region", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_display_script", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_display_variant", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_keywords", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_primary_language", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_region", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_get_script", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_is_right_to_left", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_lookup", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_minimize_subtags", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_parse", "intl"),
    #[cfg(feature = "ext-intl")]
    ("locale_set_default", "intl"),
    ("localeconv", "standard"),
    ("localtime", "date"),
    ("log", "standard"),
    ("log10", "standard"),
    ("log1p", "standard"),
    ("logicexception", "SPL"),
    ("long2ip", "standard"),
    ("lstat", "standard"),
    ("ltrim", "standard"),
    ("mail", "standard"),
    ("max", "standard"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_check_encoding", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_chr", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_convert_case", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_convert_encoding", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_convert_kana", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_convert_variables", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_decode_mimeheader", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_decode_numericentity", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_detect_encoding", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_detect_order", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_encode_mimeheader", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_encode_numericentity", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_encoding_aliases", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_match", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_replace", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_replace_callback", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_search", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_search_getpos", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_search_getregs", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_search_init", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_search_pos", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_search_regs", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ereg_search_setpos", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_eregi", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_eregi_replace", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_get_info", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_http_input", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_http_output", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_internal_encoding", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_language", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_lcfirst", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_list_encodings", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ltrim", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ord", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_output_handler", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_parse_str", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_preferred_mime_name", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_regex_encoding", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_regex_set_options", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_rtrim", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_scrub", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_send_mail", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_split", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_str_pad", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_str_split", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strcut", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strimwidth", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_stripos", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_stristr", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strlen", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strpos", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strrchr", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strrichr", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strripos", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strrpos", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strstr", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strtolower", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strtoupper", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_strwidth", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_substitute_character", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_substr", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_substr_count", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_trim", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("mb_ucfirst", "mbstring"),
    ("md5", "standard"),
    ("md5_file", "standard"),
    ("memory_get_peak_usage", "standard"),
    ("memory_get_usage", "standard"),
    ("memory_reset_peak_usage", "standard"),
    #[cfg(feature = "ext-intl")]
    ("messageformatter", "intl"),
    ("metaphone", "standard"),
    ("method_exists", "Core"),
    ("mhash", "hash"),
    ("mhash_count", "hash"),
    ("mhash_get_block_size", "hash"),
    ("mhash_get_hash_name", "hash"),
    ("mhash_keygen_s2k", "hash"),
    ("microtime", "standard"),
    ("mime_content_type", "fileinfo"),
    ("min", "standard"),
    ("mkdir", "standard"),
    ("mktime", "date"),
    ("move_uploaded_file", "standard"),
    ("msg_get_queue", "sysvmsg"),
    ("msg_queue_exists", "sysvmsg"),
    ("msg_receive", "sysvmsg"),
    ("msg_remove_queue", "sysvmsg"),
    ("msg_send", "sysvmsg"),
    ("msg_set_queue", "sysvmsg"),
    ("msg_stat_queue", "sysvmsg"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_create", "intl"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_format", "intl"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_format_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_get_error_code", "intl"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_get_error_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_get_locale", "intl"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_get_pattern", "intl"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_parse", "intl"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_parse_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("msgfmt_set_pattern", "intl"),
    ("mt_getrandmax", "random"),
    ("mt_rand", "random"),
    ("mt_srand", "random"),
    ("multipleiterator", "SPL"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_affected_rows", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_autocommit", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_begin_transaction", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_change_user", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_character_set_name", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_close", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_commit", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_connect", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_connect_errno", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_connect_error", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_data_seek", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_debug", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_driver", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_dump_debug_info", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_errno", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_error", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_error_list", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_escape_string", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_execute", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_execute_query", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_all", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_array", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_assoc", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_column", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_field", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_field_direct", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_fields", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_lengths", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_object", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_fetch_row", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_field_count", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_field_seek", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_field_tell", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_free_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_charset", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_client_info", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_client_stats", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_client_version", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_connection_stats", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_host_info", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_links_stats", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_proto_info", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_server_info", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_server_version", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_get_warnings", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_info", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_init", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_insert_id", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_kill", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_more_results", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_multi_query", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_next_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_num_fields", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_num_rows", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_options", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_ping", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_poll", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_prepare", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_query", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_real_connect", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_real_escape_string", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_real_query", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_reap_async_query", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_refresh", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_release_savepoint", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_report", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_rollback", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_savepoint", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_select_db", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_set_charset", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_set_opt", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_sql_exception", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_sqlstate", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_ssl_set", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stat", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_affected_rows", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_attr_get", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_attr_set", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_bind_param", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_bind_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_close", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_data_seek", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_errno", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_error", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_error_list", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_execute", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_fetch", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_field_count", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_free_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_get_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_get_warnings", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_init", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_insert_id", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_more_results", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_next_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_num_rows", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_param_count", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_prepare", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_reset", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_result_metadata", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_send_long_data", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_sqlstate", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_stmt_store_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_store_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_thread_id", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_thread_safe", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_use_result", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_warning", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("mysqli_warning_count", "mysqli"),
    ("natcasesort", "standard"),
    ("natsort", "standard"),
    ("net_get_interfaces", "standard"),
    ("next", "standard"),
    #[cfg(feature = "ext-gettext")]
    ("ngettext", "gettext"),
    ("nl2br", "standard"),
    ("nl_langinfo", "standard"),
    ("nodiscard", "Core"),
    ("norewinditerator", "SPL"),
    #[cfg(feature = "ext-intl")]
    ("normalizer", "intl"),
    #[cfg(feature = "ext-intl")]
    ("normalizer_get_raw_decomposition", "intl"),
    #[cfg(feature = "ext-intl")]
    ("normalizer_is_normalized", "intl"),
    #[cfg(feature = "ext-intl")]
    ("normalizer_normalize", "intl"),
    ("number_format", "standard"),
    #[cfg(feature = "ext-intl")]
    ("numberformatter", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_create", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_format", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_format_currency", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_get_attribute", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_get_error_code", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_get_error_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_get_locale", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_get_pattern", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_get_symbol", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_get_text_attribute", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_parse", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_parse_currency", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_set_attribute", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_set_pattern", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_set_symbol", "intl"),
    #[cfg(feature = "ext-intl")]
    ("numfmt_set_text_attribute", "intl"),
    ("ob_clean", "standard"),
    ("ob_end_clean", "standard"),
    ("ob_end_flush", "standard"),
    ("ob_flush", "standard"),
    ("ob_get_clean", "standard"),
    ("ob_get_contents", "standard"),
    ("ob_get_flush", "standard"),
    ("ob_get_length", "standard"),
    ("ob_get_level", "standard"),
    ("ob_get_status", "standard"),
    #[cfg(feature = "ext-zlib")]
    ("ob_gzhandler", "zlib"),
    ("ob_implicit_flush", "standard"),
    ("ob_list_handlers", "standard"),
    ("ob_start", "standard"),
    ("octdec", "standard"),
    #[cfg(feature = "ext-odbc")]
    ("odbc\\connection", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc\\result", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_autocommit", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_binmode", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_close", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_close_all", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_columnprivileges", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_columns", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_commit", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_connect", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_connection_string_is_quoted", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_connection_string_quote", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_connection_string_should_quote", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_cursor", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_data_source", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_do", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_error", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_errormsg", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_exec", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_execute", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_fetch_array", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_fetch_into", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_fetch_object", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_fetch_row", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_field_len", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_field_name", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_field_num", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_field_precision", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_field_scale", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_field_type", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_foreignkeys", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_free_result", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_gettypeinfo", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_longreadlen", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_next_result", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_num_fields", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_num_rows", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_pconnect", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_prepare", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_primarykeys", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_procedurecolumns", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_procedures", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_result", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_result_all", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_rollback", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_setoption", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_specialcolumns", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_statistics", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_tableprivileges", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("odbc_tables", "odbc"),
    ("opendir", "standard"),
    ("openlog", "standard"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_cipher_iv_length", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_cipher_key_length", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_cms_decrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_cms_encrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_cms_read", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_cms_sign", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_cms_verify", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_csr_export", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_csr_export_to_file", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_csr_get_public_key", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_csr_get_subject", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_csr_new", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_csr_sign", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_decrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_dh_compute_key", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_digest", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_encrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_error_string", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_free_key", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_get_cert_locations", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_get_cipher_methods", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_get_curve_names", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_get_md_methods", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_get_privatekey", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_get_publickey", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_open", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_password_hash", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_password_verify", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pbkdf2", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkcs12_export", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkcs12_export_to_file", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkcs12_read", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkcs7_decrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkcs7_encrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkcs7_read", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkcs7_sign", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkcs7_verify", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkey_derive", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkey_export", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkey_export_to_file", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkey_free", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkey_get_details", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkey_get_private", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkey_get_public", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_pkey_new", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_private_decrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_private_encrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_public_decrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_public_encrypt", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_random_pseudo_bytes", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_seal", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_sign", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_spki_export", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_spki_export_challenge", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_spki_new", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_spki_verify", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_verify", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_x509_check_private_key", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_x509_checkpurpose", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_x509_export", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_x509_export_to_file", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_x509_fingerprint", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_x509_free", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_x509_parse", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_x509_read", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("openssl_x509_verify", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("opensslasymmetrickey", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("opensslcertificate", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("opensslcertificatesigningrequest", "openssl"),
    ("ord", "standard"),
    ("outeriterator", "SPL"),
    ("outofboundsexception", "SPL"),
    ("outofrangeexception", "SPL"),
    ("output_add_rewrite_var", "standard"),
    ("output_reset_rewrite_vars", "standard"),
    ("overflowexception", "SPL"),
    ("override", "Core"),
    ("pack", "standard"),
    ("parentiterator", "SPL"),
    ("parse_ini_file", "standard"),
    ("parse_ini_string", "standard"),
    ("parse_str", "standard"),
    ("parse_url", "standard"),
    ("parseerror", "Core"),
    ("passthru", "standard"),
    ("password_algos", "standard"),
    ("password_get_info", "standard"),
    ("password_hash", "standard"),
    ("password_needs_rehash", "standard"),
    ("password_verify", "standard"),
    ("pathinfo", "standard"),
    ("pclose", "standard"),
    ("pcntl\\qosclass", "pcntl"),
    ("pcntl_alarm", "pcntl"),
    ("pcntl_async_signals", "pcntl"),
    ("pcntl_errno", "pcntl"),
    ("pcntl_exec", "pcntl"),
    ("pcntl_fork", "pcntl"),
    ("pcntl_forkx", "pcntl"),
    ("pcntl_get_last_error", "pcntl"),
    ("pcntl_getcpu", "pcntl"),
    ("pcntl_getcpuaffinity", "pcntl"),
    ("pcntl_getpriority", "pcntl"),
    ("pcntl_getqos_class", "pcntl"),
    ("pcntl_rfork", "pcntl"),
    ("pcntl_setcpuaffinity", "pcntl"),
    ("pcntl_setns", "pcntl"),
    ("pcntl_setpriority", "pcntl"),
    ("pcntl_setqos_class", "pcntl"),
    ("pcntl_signal", "pcntl"),
    ("pcntl_signal_dispatch", "pcntl"),
    ("pcntl_signal_get_handler", "pcntl"),
    ("pcntl_sigprocmask", "pcntl"),
    ("pcntl_sigtimedwait", "pcntl"),
    ("pcntl_sigwaitinfo", "pcntl"),
    ("pcntl_strerror", "pcntl"),
    ("pcntl_unshare", "pcntl"),
    ("pcntl_wait", "pcntl"),
    ("pcntl_waitid", "pcntl"),
    ("pcntl_waitpid", "pcntl"),
    ("pcntl_wexitstatus", "pcntl"),
    ("pcntl_wifcontinued", "pcntl"),
    ("pcntl_wifexited", "pcntl"),
    ("pcntl_wifsignaled", "pcntl"),
    ("pcntl_wifstopped", "pcntl"),
    ("pcntl_wstopsig", "pcntl"),
    ("pcntl_wtermsig", "pcntl"),
    ("pdo", "PDO"),
    #[cfg(feature = "ext-pdo-dblib")]
    ("pdo\\dblib", "pdo_dblib"),
    #[cfg(feature = "ext-pdo-mysql")]
    ("pdo\\mysql", "pdo_mysql"),
    #[cfg(feature = "ext-pdo-odbc")]
    ("pdo\\odbc", "PDO_ODBC"),
    #[cfg(feature = "ext-pdo-pgsql")]
    ("pdo\\pgsql", "pdo_pgsql"),
    #[cfg(feature = "ext-pdo-sqlite")]
    ("pdo\\sqlite", "pdo_sqlite"),
    ("pdo_drivers", "PDO"),
    #[cfg(feature = "ext-pdo-pgsql")]
    ("pdo_pgsql_ext", "pdo_pgsql"),
    ("pdoexception", "PDO"),
    ("pdorow", "PDO"),
    ("pdostatement", "PDO"),
    ("pfsockopen", "standard"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_affected_rows", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_cancel_query", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_change_password", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_client_encoding", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_clientencoding", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_close", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_close_stmt", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_cmdtuples", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_connect", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_connect_poll", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_connection_busy", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_connection_reset", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_connection_status", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_consume_input", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_convert", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_copy_from", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_copy_to", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_dbname", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_delete", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_end_copy", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_errormessage", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_escape_bytea", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_escape_identifier", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_escape_literal", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_escape_string", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_exec", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_execute", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fetch_all", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fetch_all_columns", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fetch_array", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fetch_assoc", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fetch_object", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fetch_result", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fetch_row", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_field_is_null", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_field_name", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_field_num", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_field_prtlen", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_field_size", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_field_table", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_field_type", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_field_type_oid", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fieldisnull", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fieldname", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fieldnum", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fieldprtlen", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fieldsize", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_fieldtype", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_flush", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_free_result", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_freeresult", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_get_notify", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_get_pid", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_get_result", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_getlastoid", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_host", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_insert", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_jit", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_last_error", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_last_notice", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_last_oid", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_close", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_create", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_export", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_import", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_open", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_read", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_read_all", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_seek", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_tell", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_truncate", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_unlink", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lo_write", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_loclose", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_locreate", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_loexport", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_loimport", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_loopen", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_loread", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_loreadall", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lounlink", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_lowrite", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_meta_data", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_num_fields", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_num_rows", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_numfields", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_numrows", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_options", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_parameter_status", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_pconnect", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_ping", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_port", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_prepare", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_put_copy_data", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_put_copy_end", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_put_line", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_query", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_query_params", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_result", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_result_error", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_result_error_field", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_result_memory_size", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_result_seek", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_result_status", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_select", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_send_execute", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_send_prepare", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_send_query", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_send_query_params", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_set_chunked_rows_size", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_set_client_encoding", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_set_error_context_visibility", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_set_error_verbosity", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_setclientencoding", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_socket", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_socket_poll", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_trace", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_transaction_status", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_tty", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_unescape_bytea", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_untrace", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_update", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pg_version", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pgsql\\connection", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pgsql\\lob", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("pgsql\\result", "pgsql"),
    ("phar", "phar"),
    ("phardata", "phar"),
    ("pharexception", "phar"),
    ("pharfileinfo", "phar"),
    ("php_ini_loaded_file", "standard"),
    ("php_ini_scanned_files", "standard"),
    ("php_sapi_name", "standard"),
    ("php_strip_whitespace", "standard"),
    ("php_uname", "standard"),
    ("php_user_filter", "standard"),
    ("phpcredits", "standard"),
    ("phpinfo", "standard"),
    ("phptoken", "tokenizer"),
    ("phpversion", "standard"),
    ("pi", "standard"),
    ("popen", "standard"),
    ("pos", "standard"),
    ("posix_access", "posix"),
    ("posix_ctermid", "posix"),
    ("posix_eaccess", "posix"),
    ("posix_errno", "posix"),
    ("posix_fpathconf", "posix"),
    ("posix_get_last_error", "posix"),
    ("posix_getcwd", "posix"),
    ("posix_getegid", "posix"),
    ("posix_geteuid", "posix"),
    ("posix_getgid", "posix"),
    ("posix_getgrgid", "posix"),
    ("posix_getgrnam", "posix"),
    ("posix_getgroups", "posix"),
    ("posix_getlogin", "posix"),
    ("posix_getpgid", "posix"),
    ("posix_getpgrp", "posix"),
    ("posix_getpid", "posix"),
    ("posix_getppid", "posix"),
    ("posix_getpwnam", "posix"),
    ("posix_getpwuid", "posix"),
    ("posix_getrlimit", "posix"),
    ("posix_getsid", "posix"),
    ("posix_getuid", "posix"),
    ("posix_initgroups", "posix"),
    ("posix_isatty", "posix"),
    ("posix_kill", "posix"),
    ("posix_mkfifo", "posix"),
    ("posix_mknod", "posix"),
    ("posix_pathconf", "posix"),
    ("posix_setegid", "posix"),
    ("posix_seteuid", "posix"),
    ("posix_setgid", "posix"),
    ("posix_setpgid", "posix"),
    ("posix_setrlimit", "posix"),
    ("posix_setsid", "posix"),
    ("posix_setuid", "posix"),
    ("posix_strerror", "posix"),
    ("posix_sysconf", "posix"),
    ("posix_times", "posix"),
    ("posix_ttyname", "posix"),
    ("posix_uname", "posix"),
    ("pow", "standard"),
    ("preg_filter", "pcre"),
    ("preg_grep", "pcre"),
    ("preg_last_error", "pcre"),
    ("preg_last_error_msg", "pcre"),
    ("preg_match", "pcre"),
    ("preg_match_all", "pcre"),
    ("preg_quote", "pcre"),
    ("preg_replace", "pcre"),
    ("preg_replace_callback", "pcre"),
    ("preg_replace_callback_array", "pcre"),
    ("preg_split", "pcre"),
    ("prev", "standard"),
    ("print_r", "standard"),
    ("printf", "standard"),
    ("proc_close", "standard"),
    ("proc_get_status", "standard"),
    ("proc_nice", "standard"),
    ("proc_open", "standard"),
    ("proc_terminate", "standard"),
    ("property_exists", "Core"),
    ("propertyhooktype", "Reflection"),
    ("putenv", "standard"),
    ("quoted_printable_decode", "standard"),
    ("quoted_printable_encode", "standard"),
    ("quotemeta", "standard"),
    ("rad2deg", "standard"),
    ("rand", "random"),
    ("random\\brokenrandomengineerror", "random"),
    ("random\\cryptosafeengine", "random"),
    ("random\\engine", "random"),
    ("random\\engine\\mt19937", "random"),
    ("random\\engine\\pcgoneseq128xslrr64", "random"),
    ("random\\engine\\secure", "random"),
    ("random\\engine\\xoshiro256starstar", "random"),
    ("random\\intervalboundary", "random"),
    ("random\\randomerror", "random"),
    ("random\\randomexception", "random"),
    ("random\\randomizer", "random"),
    ("random_bytes", "random"),
    ("random_int", "random"),
    ("range", "standard"),
    ("rangeexception", "SPL"),
    ("rawurldecode", "standard"),
    ("rawurlencode", "standard"),
    ("readdir", "standard"),
    ("readfile", "standard"),
    #[cfg(feature = "ext-zlib")]
    ("readgzfile", "zlib"),
    #[cfg(feature = "ext-readline")]
    ("readline", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_add_history", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_callback_handler_install", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_callback_handler_remove", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_callback_read_char", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_clear_history", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_completion_function", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_info", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_on_new_line", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_read_history", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_redisplay", "readline"),
    #[cfg(feature = "ext-readline")]
    ("readline_write_history", "readline"),
    ("readlink", "standard"),
    ("realpath", "standard"),
    ("realpath_cache_get", "standard"),
    ("realpath_cache_size", "standard"),
    ("recursivearrayiterator", "SPL"),
    ("recursivecachingiterator", "SPL"),
    ("recursivecallbackfilteriterator", "SPL"),
    ("recursivedirectoryiterator", "SPL"),
    ("recursivefilteriterator", "SPL"),
    ("recursiveiterator", "SPL"),
    ("recursiveiteratoriterator", "SPL"),
    ("recursiveregexiterator", "SPL"),
    ("recursivetreeiterator", "SPL"),
    ("reflection", "Reflection"),
    ("reflectionattribute", "Reflection"),
    ("reflectionclass", "Reflection"),
    ("reflectionclassconstant", "Reflection"),
    ("reflectionconstant", "Reflection"),
    ("reflectionenum", "Reflection"),
    ("reflectionenumbackedcase", "Reflection"),
    ("reflectionenumunitcase", "Reflection"),
    ("reflectionexception", "Reflection"),
    ("reflectionextension", "Reflection"),
    ("reflectionfiber", "Reflection"),
    ("reflectionfunction", "Reflection"),
    ("reflectionfunctionabstract", "Reflection"),
    ("reflectiongenerator", "Reflection"),
    ("reflectionintersectiontype", "Reflection"),
    ("reflectionmethod", "Reflection"),
    ("reflectionnamedtype", "Reflection"),
    ("reflectionobject", "Reflection"),
    ("reflectionparameter", "Reflection"),
    ("reflectionproperty", "Reflection"),
    ("reflectionreference", "Reflection"),
    ("reflectiontype", "Reflection"),
    ("reflectionuniontype", "Reflection"),
    ("reflectionzendextension", "Reflection"),
    ("reflector", "Reflection"),
    ("regexiterator", "SPL"),
    ("register_shutdown_function", "standard"),
    ("register_tick_function", "standard"),
    ("rename", "standard"),
    ("request_parse_body", "standard"),
    ("requestparsebodyexception", "Core"),
    ("reset", "standard"),
    #[cfg(feature = "ext-intl")]
    ("resourcebundle", "intl"),
    #[cfg(feature = "ext-intl")]
    ("resourcebundle_count", "intl"),
    #[cfg(feature = "ext-intl")]
    ("resourcebundle_create", "intl"),
    #[cfg(feature = "ext-intl")]
    ("resourcebundle_get", "intl"),
    #[cfg(feature = "ext-intl")]
    ("resourcebundle_get_error_code", "intl"),
    #[cfg(feature = "ext-intl")]
    ("resourcebundle_get_error_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("resourcebundle_locales", "intl"),
    ("restore_error_handler", "Core"),
    ("restore_exception_handler", "Core"),
    ("returntypewillchange", "Core"),
    ("rewind", "standard"),
    ("rewinddir", "standard"),
    ("rmdir", "standard"),
    ("round", "standard"),
    ("roundingmode", "standard"),
    ("rsort", "standard"),
    ("rtrim", "standard"),
    ("runtimeexception", "SPL"),
    ("sapi_windows_cp_conv", "standard"),
    ("sapi_windows_cp_get", "standard"),
    ("sapi_windows_cp_is_utf8", "standard"),
    ("sapi_windows_cp_set", "standard"),
    ("sapi_windows_generate_ctrl_event", "standard"),
    ("sapi_windows_set_ctrl_handler", "standard"),
    ("sapi_windows_vt100_support", "standard"),
    ("scandir", "standard"),
    ("seekableiterator", "SPL"),
    ("sem_acquire", "sysvsem"),
    ("sem_get", "sysvsem"),
    ("sem_release", "sysvsem"),
    ("sem_remove", "sysvsem"),
    ("sensitiveparameter", "Core"),
    ("sensitiveparametervalue", "Core"),
    ("serializable", "Core"),
    ("serialize", "standard"),
    ("session_abort", "session"),
    ("session_cache_expire", "session"),
    ("session_cache_limiter", "session"),
    ("session_commit", "session"),
    ("session_create_id", "session"),
    ("session_decode", "session"),
    ("session_destroy", "session"),
    ("session_encode", "session"),
    ("session_gc", "session"),
    ("session_get_cookie_params", "session"),
    ("session_id", "session"),
    ("session_module_name", "session"),
    ("session_name", "session"),
    ("session_regenerate_id", "session"),
    ("session_register_shutdown", "session"),
    ("session_reset", "session"),
    ("session_save_path", "session"),
    ("session_set_cookie_params", "session"),
    ("session_set_save_handler", "session"),
    ("session_start", "session"),
    ("session_status", "session"),
    ("session_unset", "session"),
    ("session_write_close", "session"),
    ("sessionhandler", "session"),
    ("sessionhandlerinterface", "session"),
    ("sessionidinterface", "session"),
    ("sessionupdatetimestamphandlerinterface", "session"),
    ("set_error_handler", "Core"),
    ("set_exception_handler", "Core"),
    ("set_file_buffer", "standard"),
    ("set_include_path", "standard"),
    ("set_time_limit", "standard"),
    ("setcookie", "standard"),
    ("setlocale", "standard"),
    ("setrawcookie", "standard"),
    ("settype", "standard"),
    ("sha1", "standard"),
    ("sha1_file", "standard"),
    ("shell_exec", "standard"),
    ("shm_attach", "sysvshm"),
    ("shm_detach", "sysvshm"),
    ("shm_get_var", "sysvshm"),
    ("shm_has_var", "sysvshm"),
    ("shm_put_var", "sysvshm"),
    ("shm_remove", "sysvshm"),
    ("shm_remove_var", "sysvshm"),
    ("shmop", "shmop"),
    ("shmop_close", "shmop"),
    ("shmop_delete", "shmop"),
    ("shmop_open", "shmop"),
    ("shmop_read", "shmop"),
    ("shmop_size", "shmop"),
    ("shmop_write", "shmop"),
    ("show_source", "standard"),
    ("shuffle", "standard"),
    ("similar_text", "standard"),
    #[cfg(feature = "ext-simplexml")]
    ("simplexml_import_dom", "SimpleXML"),
    #[cfg(feature = "ext-simplexml")]
    ("simplexml_load_file", "SimpleXML"),
    #[cfg(feature = "ext-simplexml")]
    ("simplexml_load_string", "SimpleXML"),
    #[cfg(feature = "ext-simplexml")]
    ("simplexmlelement", "SimpleXML"),
    #[cfg(feature = "ext-simplexml")]
    ("simplexmliterator", "SimpleXML"),
    ("sin", "standard"),
    ("sinh", "standard"),
    ("sizeof", "standard"),
    ("sleep", "standard"),
    #[cfg(feature = "ext-snmp")]
    ("snmp", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp2_get", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp2_getnext", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp2_real_walk", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp2_set", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp2_walk", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp3_get", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp3_getnext", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp3_real_walk", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp3_set", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp3_walk", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp_get_quick_print", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp_get_valueretrieval", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp_read_mib", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp_set_enum_print", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp_set_oid_numeric_print", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp_set_oid_output_format", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp_set_quick_print", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmp_set_valueretrieval", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmpexception", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmpget", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmpgetnext", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmprealwalk", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmpset", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmpwalk", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("snmpwalkoid", "snmp"),
    #[cfg(feature = "ext-soap")]
    ("soap\\sdl", "soap"),
    #[cfg(feature = "ext-soap")]
    ("soap\\url", "soap"),
    #[cfg(feature = "ext-soap")]
    ("soapclient", "soap"),
    #[cfg(feature = "ext-soap")]
    ("soapfault", "soap"),
    #[cfg(feature = "ext-soap")]
    ("soapheader", "soap"),
    #[cfg(feature = "ext-soap")]
    ("soapparam", "soap"),
    #[cfg(feature = "ext-soap")]
    ("soapserver", "soap"),
    #[cfg(feature = "ext-soap")]
    ("soapvar", "soap"),
    ("socket", "sockets"),
    ("socket_accept", "sockets"),
    ("socket_addrinfo_bind", "sockets"),
    ("socket_addrinfo_connect", "sockets"),
    ("socket_addrinfo_explain", "sockets"),
    ("socket_addrinfo_lookup", "sockets"),
    ("socket_atmark", "sockets"),
    ("socket_bind", "sockets"),
    ("socket_clear_error", "sockets"),
    ("socket_close", "sockets"),
    ("socket_cmsg_space", "sockets"),
    ("socket_connect", "sockets"),
    ("socket_create", "sockets"),
    ("socket_create_listen", "sockets"),
    ("socket_create_pair", "sockets"),
    ("socket_export_stream", "sockets"),
    ("socket_get_option", "sockets"),
    ("socket_get_status", "standard"),
    ("socket_getopt", "sockets"),
    ("socket_getpeername", "sockets"),
    ("socket_getsockname", "sockets"),
    ("socket_import_stream", "sockets"),
    ("socket_last_error", "sockets"),
    ("socket_listen", "sockets"),
    ("socket_read", "sockets"),
    ("socket_recv", "sockets"),
    ("socket_recvfrom", "sockets"),
    ("socket_recvmsg", "sockets"),
    ("socket_select", "sockets"),
    ("socket_send", "sockets"),
    ("socket_sendmsg", "sockets"),
    ("socket_sendto", "sockets"),
    ("socket_set_block", "sockets"),
    ("socket_set_blocking", "standard"),
    ("socket_set_nonblock", "sockets"),
    ("socket_set_option", "sockets"),
    ("socket_set_timeout", "standard"),
    ("socket_setopt", "sockets"),
    ("socket_shutdown", "sockets"),
    ("socket_strerror", "sockets"),
    ("socket_write", "sockets"),
    ("socket_wsaprotocol_info_export", "sockets"),
    ("socket_wsaprotocol_info_import", "sockets"),
    ("socket_wsaprotocol_info_release", "sockets"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_add", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_base642bin", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_bin2base64", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_bin2hex", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_compare", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aegis128l_decrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aegis128l_encrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aegis128l_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aegis256_decrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aegis256_encrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aegis256_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aes256gcm_decrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aes256gcm_encrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aes256gcm_is_available", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_aes256gcm_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_chacha20poly1305_decrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_chacha20poly1305_encrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_chacha20poly1305_ietf_decrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_chacha20poly1305_ietf_encrypt", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_chacha20poly1305_ietf_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_chacha20poly1305_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_aead_xchacha20poly1305_ietf_decrypt",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_aead_xchacha20poly1305_ietf_encrypt",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_aead_xchacha20poly1305_ietf_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_auth", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_auth_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_auth_verify", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_box", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_box_keypair", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_box_keypair_from_secretkey_and_publickey",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_box_open", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_box_publickey", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_box_publickey_from_secretkey", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_box_seal", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_box_seal_open", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_box_secretkey", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_box_seed_keypair", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_add", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_from_hash", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_is_valid_point", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_random", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_scalar_add", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_core_ristretto255_scalar_complement",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_scalar_invert", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_scalar_mul", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_scalar_negate", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_scalar_random", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_scalar_reduce", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_scalar_sub", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_core_ristretto255_sub", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_generichash", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_generichash_final", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_generichash_init", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_generichash_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_generichash_update", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_kdf_derive_from_key", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_kdf_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_kx_client_session_keys", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_kx_keypair", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_kx_publickey", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_kx_secretkey", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_kx_seed_keypair", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_kx_server_session_keys", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_pwhash", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_pwhash_scryptsalsa208sha256", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_pwhash_scryptsalsa208sha256_str", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_pwhash_scryptsalsa208sha256_str_verify",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_pwhash_str", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_pwhash_str_needs_rehash", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_pwhash_str_verify", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_scalarmult", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_scalarmult_base", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_scalarmult_ristretto255", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_scalarmult_ristretto255_base", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_secretbox", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_secretbox_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_secretbox_open", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_secretstream_xchacha20poly1305_init_pull",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_secretstream_xchacha20poly1305_init_push",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_secretstream_xchacha20poly1305_keygen",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_secretstream_xchacha20poly1305_pull",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_secretstream_xchacha20poly1305_push",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_secretstream_xchacha20poly1305_rekey",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_shorthash", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_shorthash_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_detached", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_ed25519_pk_to_curve25519", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_ed25519_sk_to_curve25519", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_keypair", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "sodium_crypto_sign_keypair_from_secretkey_and_publickey",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_open", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_publickey", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_publickey_from_secretkey", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_secretkey", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_seed_keypair", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_sign_verify_detached", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_stream", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_stream_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_stream_xchacha20", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_stream_xchacha20_keygen", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_stream_xchacha20_xor", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_stream_xchacha20_xor_ic", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_crypto_stream_xor", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_hex2bin", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_increment", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_memcmp", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_memzero", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_pad", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodium_unpad", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("sodiumexception", "sodium"),
    ("sort", "standard"),
    ("soundex", "standard"),
    ("spl_autoload", "SPL"),
    ("spl_autoload_call", "SPL"),
    ("spl_autoload_extensions", "SPL"),
    ("spl_autoload_functions", "SPL"),
    ("spl_autoload_register", "SPL"),
    ("spl_autoload_unregister", "SPL"),
    ("spl_classes", "SPL"),
    ("spl_object_hash", "SPL"),
    ("spl_object_id", "SPL"),
    ("spldoublylinkedlist", "SPL"),
    ("splfileinfo", "SPL"),
    ("splfileobject", "SPL"),
    ("splfixedarray", "SPL"),
    ("splheap", "SPL"),
    ("splmaxheap", "SPL"),
    ("splminheap", "SPL"),
    ("splobjectstorage", "SPL"),
    ("splobserver", "SPL"),
    ("splpriorityqueue", "SPL"),
    ("splqueue", "SPL"),
    ("splstack", "SPL"),
    ("splsubject", "SPL"),
    ("spltempfileobject", "SPL"),
    #[cfg(feature = "ext-intl")]
    ("spoofchecker", "intl"),
    ("sprintf", "standard"),
    #[cfg(feature = "ext-sqlite3")]
    ("sqlite3", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("sqlite3exception", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("sqlite3result", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("sqlite3stmt", "sqlite3"),
    ("sqrt", "standard"),
    ("srand", "random"),
    ("sscanf", "standard"),
    ("stat", "standard"),
    ("stdclass", "Core"),
    ("str_contains", "standard"),
    ("str_decrement", "standard"),
    ("str_ends_with", "standard"),
    ("str_getcsv", "standard"),
    ("str_increment", "standard"),
    ("str_ireplace", "standard"),
    ("str_pad", "standard"),
    ("str_repeat", "standard"),
    ("str_replace", "standard"),
    ("str_rot13", "standard"),
    ("str_shuffle", "standard"),
    ("str_split", "standard"),
    ("str_starts_with", "standard"),
    ("str_word_count", "standard"),
    ("strcasecmp", "Core"),
    ("strchr", "standard"),
    ("strcmp", "Core"),
    ("strcoll", "standard"),
    ("strcspn", "standard"),
    ("stream_bucket_append", "standard"),
    ("stream_bucket_make_writeable", "standard"),
    ("stream_bucket_new", "standard"),
    ("stream_bucket_prepend", "standard"),
    ("stream_context_create", "standard"),
    ("stream_context_get_default", "standard"),
    ("stream_context_get_options", "standard"),
    ("stream_context_get_params", "standard"),
    ("stream_context_set_default", "standard"),
    ("stream_context_set_option", "standard"),
    ("stream_context_set_options", "standard"),
    ("stream_context_set_params", "standard"),
    ("stream_copy_to_stream", "standard"),
    ("stream_filter_append", "standard"),
    ("stream_filter_prepend", "standard"),
    ("stream_filter_register", "standard"),
    ("stream_filter_remove", "standard"),
    ("stream_get_contents", "standard"),
    ("stream_get_filters", "standard"),
    ("stream_get_line", "standard"),
    ("stream_get_meta_data", "standard"),
    ("stream_get_transports", "standard"),
    ("stream_get_wrappers", "standard"),
    ("stream_is_local", "standard"),
    ("stream_isatty", "standard"),
    ("stream_register_wrapper", "standard"),
    ("stream_resolve_include_path", "standard"),
    ("stream_select", "standard"),
    ("stream_set_blocking", "standard"),
    ("stream_set_chunk_size", "standard"),
    ("stream_set_read_buffer", "standard"),
    ("stream_set_timeout", "standard"),
    ("stream_set_write_buffer", "standard"),
    ("stream_socket_accept", "standard"),
    ("stream_socket_client", "standard"),
    ("stream_socket_enable_crypto", "standard"),
    ("stream_socket_get_name", "standard"),
    ("stream_socket_pair", "standard"),
    ("stream_socket_recvfrom", "standard"),
    ("stream_socket_sendto", "standard"),
    ("stream_socket_server", "standard"),
    ("stream_socket_shutdown", "standard"),
    ("stream_supports_lock", "standard"),
    ("stream_wrapper_register", "standard"),
    ("stream_wrapper_restore", "standard"),
    ("stream_wrapper_unregister", "standard"),
    ("streambucket", "standard"),
    ("strftime", "date"),
    ("stringable", "Core"),
    ("strip_tags", "standard"),
    ("stripcslashes", "standard"),
    ("stripos", "standard"),
    ("stripslashes", "standard"),
    ("stristr", "standard"),
    ("strlen", "Core"),
    ("strnatcasecmp", "standard"),
    ("strnatcmp", "standard"),
    ("strncasecmp", "Core"),
    ("strncmp", "Core"),
    ("strpbrk", "standard"),
    ("strpos", "standard"),
    ("strptime", "standard"),
    ("strrchr", "standard"),
    ("strrev", "standard"),
    ("strripos", "standard"),
    ("strrpos", "standard"),
    ("strspn", "standard"),
    ("strstr", "standard"),
    ("strtok", "standard"),
    ("strtolower", "standard"),
    ("strtotime", "date"),
    ("strtoupper", "standard"),
    ("strtr", "standard"),
    ("strval", "standard"),
    ("substr", "standard"),
    ("substr_compare", "standard"),
    ("substr_count", "standard"),
    ("substr_replace", "standard"),
    ("symlink", "standard"),
    ("sys_get_temp_dir", "standard"),
    ("sys_getloadavg", "standard"),
    ("syslog", "standard"),
    ("system", "standard"),
    ("sysvmessagequeue", "sysvmsg"),
    ("sysvsemaphore", "sysvsem"),
    ("sysvsharedmemory", "sysvshm"),
    ("tan", "standard"),
    ("tanh", "standard"),
    ("tempnam", "standard"),
    #[cfg(feature = "ext-gettext")]
    ("textdomain", "gettext"),
    ("throwable", "Core"),
    #[cfg(feature = "ext-tidy")]
    ("tidy", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_access_count", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_clean_repair", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_config_count", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_diagnose", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_error_count", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_body", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_config", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_error_buffer", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_head", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_html", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_html_ver", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_opt_doc", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_output", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_release", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_root", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_get_status", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_getopt", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_is_xhtml", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_is_xml", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_parse_file", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_parse_string", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_repair_file", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_repair_string", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidy_warning_count", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("tidynode", "tidy"),
    ("time", "date"),
    ("time_nanosleep", "standard"),
    ("time_sleep_until", "standard"),
    ("timezone_abbreviations_list", "date"),
    ("timezone_identifiers_list", "date"),
    ("timezone_location_get", "date"),
    ("timezone_name_from_abbr", "date"),
    ("timezone_name_get", "date"),
    ("timezone_offset_get", "date"),
    ("timezone_open", "date"),
    ("timezone_transitions_get", "date"),
    ("timezone_version_get", "date"),
    ("tmpfile", "standard"),
    ("token_get_all", "tokenizer"),
    ("token_name", "tokenizer"),
    ("touch", "standard"),
    ("trait_exists", "Core"),
    #[cfg(feature = "ext-intl")]
    ("transliterator", "intl"),
    #[cfg(feature = "ext-intl")]
    ("transliterator_create", "intl"),
    #[cfg(feature = "ext-intl")]
    ("transliterator_create_from_rules", "intl"),
    #[cfg(feature = "ext-intl")]
    ("transliterator_create_inverse", "intl"),
    #[cfg(feature = "ext-intl")]
    ("transliterator_get_error_code", "intl"),
    #[cfg(feature = "ext-intl")]
    ("transliterator_get_error_message", "intl"),
    #[cfg(feature = "ext-intl")]
    ("transliterator_list_ids", "intl"),
    #[cfg(feature = "ext-intl")]
    ("transliterator_transliterate", "intl"),
    ("traversable", "Core"),
    ("trigger_error", "Core"),
    ("trim", "standard"),
    ("typeerror", "Core"),
    ("uasort", "standard"),
    ("ucfirst", "standard"),
    #[cfg(feature = "ext-intl")]
    ("uconverter", "intl"),
    ("ucwords", "standard"),
    ("uksort", "standard"),
    ("umask", "standard"),
    ("underflowexception", "SPL"),
    ("unexpectedvalueexception", "SPL"),
    ("unhandledmatcherror", "Core"),
    ("uniqid", "standard"),
    ("unitenum", "Core"),
    ("unixtojd", "calendar"),
    ("unlink", "standard"),
    ("unpack", "standard"),
    ("unregister_tick_function", "standard"),
    ("unserialize", "standard"),
    ("uri\\invaliduriexception", "uri"),
    ("uri\\rfc3986\\uri", "uri"),
    ("uri\\uricomparisonmode", "uri"),
    ("uri\\urierror", "uri"),
    ("uri\\uriexception", "uri"),
    ("uri\\whatwg\\invalidurlexception", "uri"),
    ("uri\\whatwg\\url", "uri"),
    ("uri\\whatwg\\urlvalidationerror", "uri"),
    ("uri\\whatwg\\urlvalidationerrortype", "uri"),
    ("urldecode", "standard"),
    ("urlencode", "standard"),
    #[cfg(feature = "ext-soap")]
    ("use_soap_error_handler", "soap"),
    ("user_error", "Core"),
    ("usleep", "standard"),
    ("usort", "standard"),
    ("utf8_decode", "standard"),
    ("utf8_encode", "standard"),
    ("valueerror", "Core"),
    ("var_dump", "standard"),
    ("var_export", "standard"),
    ("version_compare", "standard"),
    ("vfprintf", "standard"),
    ("vprintf", "standard"),
    ("vsprintf", "standard"),
    ("weakmap", "Core"),
    ("weakreference", "Core"),
    ("wordwrap", "standard"),
    #[cfg(feature = "ext-xml")]
    ("xml_error_string", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_get_current_byte_index", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_get_current_column_number", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_get_current_line_number", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_get_error_code", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_parse", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_parse_into_struct", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_parser_create", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_parser_create_ns", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_parser_free", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_parser_get_option", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_parser_set_option", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_character_data_handler", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_default_handler", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_element_handler", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_end_namespace_decl_handler", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_external_entity_ref_handler", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_notation_decl_handler", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_object", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_processing_instruction_handler", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_start_namespace_decl_handler", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xml_set_unparsed_entity_decl_handler", "xml"),
    #[cfg(feature = "ext-xml")]
    ("xmlparser", "xml"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "xmlreader"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_attribute", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_cdata", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_comment", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_document", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_dtd", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_dtd_attlist", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_dtd_element", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_dtd_entity", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_element", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_end_pi", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_flush", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_full_end_element", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_open_memory", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_open_uri", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_output_memory", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_set_indent", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_set_indent_string", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_attribute", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_attribute_ns", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_cdata", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_comment", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_document", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_dtd", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_dtd_attlist", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_dtd_element", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_dtd_entity", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_element", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_element_ns", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_start_pi", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_text", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_attribute", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_attribute_ns", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_cdata", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_comment", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_dtd", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_dtd_attlist", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_dtd_element", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_dtd_entity", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_element", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_element_ns", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_pi", "xmlwriter"),
    #[cfg(feature = "ext-xmlwriter")]
    ("xmlwriter_write_raw", "xmlwriter"),
    #[cfg(feature = "ext-xsl")]
    ("xsltprocessor", "xsl"),
    ("zend_thread_id", "Core"),
    ("zend_version", "Core"),
    #[cfg(feature = "ext-zip")]
    ("zip_close", "zip"),
    #[cfg(feature = "ext-zip")]
    ("zip_entry_close", "zip"),
    #[cfg(feature = "ext-zip")]
    ("zip_entry_compressedsize", "zip"),
    #[cfg(feature = "ext-zip")]
    ("zip_entry_compressionmethod", "zip"),
    #[cfg(feature = "ext-zip")]
    ("zip_entry_filesize", "zip"),
    #[cfg(feature = "ext-zip")]
    ("zip_entry_name", "zip"),
    #[cfg(feature = "ext-zip")]
    ("zip_entry_open", "zip"),
    #[cfg(feature = "ext-zip")]
    ("zip_entry_read", "zip"),
    #[cfg(feature = "ext-zip")]
    ("zip_open", "zip"),
    #[cfg(feature = "ext-zip")]
    ("zip_read", "zip"),
    #[cfg(feature = "ext-zip")]
    ("ziparchive", "zip"),
    #[cfg(feature = "ext-zlib")]
    ("zlib_decode", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("zlib_encode", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("zlib_get_coding_type", "zlib"),
];

pub(super) static NOT_SERIALIZABLE: &[&str] = &[
    "addressinfo",
    "closure",
    #[cfg(feature = "ext-intl")]
    "collator",
    #[cfg(feature = "ext-curl")]
    "curlfile",
    #[cfg(feature = "ext-curl")]
    "curlhandle",
    #[cfg(feature = "ext-curl")]
    "curlmultihandle",
    #[cfg(feature = "ext-curl")]
    "curlsharehandle",
    #[cfg(feature = "ext-curl")]
    "curlsharepersistenthandle",
    "dba\\connection",
    #[cfg(feature = "ext-zlib")]
    "deflatecontext",
    "directory",
    #[cfg(feature = "ext-dom")]
    "dom\\implementation",
    #[cfg(feature = "ext-dom")]
    "dom\\namespaceinfo",
    #[cfg(feature = "ext-dom")]
    "dom\\tokenlist",
    #[cfg(feature = "ext-dom")]
    "dom\\xpath",
    #[cfg(feature = "ext-dom")]
    "domxpath",
    "ffi",
    "ffi\\cdata",
    "ffi\\ctype",
    "fiber",
    "finfo",
    "ftp\\connection",
    #[cfg(feature = "ext-gd")]
    "gdfont",
    #[cfg(feature = "ext-gd")]
    "gdimage",
    "generator",
    #[cfg(feature = "ext-zlib")]
    "inflatecontext",
    "internaliterator",
    #[cfg(feature = "ext-intl")]
    "intlbreakiterator",
    #[cfg(feature = "ext-intl")]
    "intlcalendar",
    #[cfg(feature = "ext-intl")]
    "intlcodepointbreakiterator",
    #[cfg(feature = "ext-intl")]
    "intldateformatter",
    #[cfg(feature = "ext-intl")]
    "intldatepatterngenerator",
    #[cfg(feature = "ext-intl")]
    "intlgregoriancalendar",
    #[cfg(feature = "ext-intl")]
    "intliterator",
    #[cfg(feature = "ext-intl")]
    "intllistformatter",
    #[cfg(feature = "ext-intl")]
    "intlpartsiterator",
    #[cfg(feature = "ext-intl")]
    "intlrulebasedbreakiterator",
    #[cfg(feature = "ext-intl")]
    "intltimezone",
    #[cfg(feature = "ext-ldap")]
    "ldap\\connection",
    #[cfg(feature = "ext-ldap")]
    "ldap\\result",
    #[cfg(feature = "ext-ldap")]
    "ldap\\resultentry",
    #[cfg(feature = "ext-intl")]
    "messageformatter",
    #[cfg(feature = "ext-intl")]
    "numberformatter",
    #[cfg(feature = "ext-odbc")]
    "odbc\\connection",
    #[cfg(feature = "ext-odbc")]
    "odbc\\result",
    #[cfg(feature = "ext-openssl")]
    "opensslasymmetrickey",
    #[cfg(feature = "ext-openssl")]
    "opensslcertificate",
    #[cfg(feature = "ext-openssl")]
    "opensslcertificatesigningrequest",
    "pdo",
    #[cfg(feature = "ext-pdo-dblib")]
    "pdo\\dblib",
    #[cfg(feature = "ext-pdo-mysql")]
    "pdo\\mysql",
    #[cfg(feature = "ext-pdo-odbc")]
    "pdo\\odbc",
    #[cfg(feature = "ext-pdo-pgsql")]
    "pdo\\pgsql",
    #[cfg(feature = "ext-pdo-sqlite")]
    "pdo\\sqlite",
    "pdorow",
    "pdostatement",
    #[cfg(feature = "ext-pgsql")]
    "pgsql\\connection",
    #[cfg(feature = "ext-pgsql")]
    "pgsql\\lob",
    #[cfg(feature = "ext-pgsql")]
    "pgsql\\result",
    "random\\engine\\secure",
    "reflectionattribute",
    "reflectionclass",
    "reflectionclassconstant",
    "reflectionconstant",
    "reflectionextension",
    "reflectionfiber",
    "reflectionfunctionabstract",
    "reflectiongenerator",
    "reflectionparameter",
    "reflectionproperty",
    "reflectionreference",
    "reflectiontype",
    "reflectionzendextension",
    #[cfg(feature = "ext-intl")]
    "resourcebundle",
    "sensitiveparametervalue",
    "shmop",
    #[cfg(feature = "ext-simplexml")]
    "simplexmlelement",
    #[cfg(feature = "ext-soap")]
    "soap\\sdl",
    #[cfg(feature = "ext-soap")]
    "soap\\url",
    "socket",
    "splfileinfo",
    #[cfg(feature = "ext-intl")]
    "spoofchecker",
    #[cfg(feature = "ext-sqlite3")]
    "sqlite3",
    #[cfg(feature = "ext-sqlite3")]
    "sqlite3result",
    #[cfg(feature = "ext-sqlite3")]
    "sqlite3stmt",
    "sysvmessagequeue",
    "sysvsemaphore",
    "sysvsharedmemory",
    #[cfg(feature = "ext-intl")]
    "transliterator",
    #[cfg(feature = "ext-intl")]
    "uconverter",
    "weakmap",
    "weakreference",
    #[cfg(feature = "ext-xml")]
    "xmlparser",
];

pub(super) static STRICT_PROPERTIES: &[&str] = &[
    "addressinfo",
    "bcmath\\number",
    "closure",
    #[cfg(feature = "ext-curl")]
    "curlhandle",
    #[cfg(feature = "ext-curl")]
    "curlmultihandle",
    #[cfg(feature = "ext-curl")]
    "curlsharehandle",
    #[cfg(feature = "ext-curl")]
    "curlsharepersistenthandle",
    "dateerror",
    "dateexception",
    "dateinvalidoperationexception",
    "dateinvalidtimezoneexception",
    "datemalformedintervalstringexception",
    "datemalformedperiodstringexception",
    "datemalformedstringexception",
    "dateobjecterror",
    "daterangeerror",
    "dba\\connection",
    #[cfg(feature = "ext-zlib")]
    "deflatecontext",
    "delayedtargetvalidation",
    "deprecated",
    "directory",
    #[cfg(feature = "ext-dom")]
    "dom\\implementation",
    #[cfg(feature = "ext-dom")]
    "dom\\namespaceinfo",
    #[cfg(feature = "ext-dom")]
    "dom\\node",
    #[cfg(feature = "ext-dom")]
    "dom\\tokenlist",
    "fiber",
    "ftp\\connection",
    #[cfg(feature = "ext-gd")]
    "gdfont",
    #[cfg(feature = "ext-gd")]
    "gdimage",
    "generator",
    #[cfg(feature = "ext-zlib")]
    "inflatecontext",
    #[cfg(feature = "ext-intl")]
    "intllistformatter",
    #[cfg(feature = "ext-ldap")]
    "ldap\\connection",
    #[cfg(feature = "ext-ldap")]
    "ldap\\result",
    #[cfg(feature = "ext-ldap")]
    "ldap\\resultentry",
    "nodiscard",
    #[cfg(feature = "ext-odbc")]
    "odbc\\connection",
    #[cfg(feature = "ext-odbc")]
    "odbc\\result",
    #[cfg(feature = "ext-openssl")]
    "opensslasymmetrickey",
    #[cfg(feature = "ext-openssl")]
    "opensslcertificate",
    #[cfg(feature = "ext-openssl")]
    "opensslcertificatesigningrequest",
    "override",
    #[cfg(feature = "ext-pdo-dblib")]
    "pdo\\dblib",
    #[cfg(feature = "ext-pdo-mysql")]
    "pdo\\mysql",
    #[cfg(feature = "ext-pdo-odbc")]
    "pdo\\odbc",
    #[cfg(feature = "ext-pdo-pgsql")]
    "pdo\\pgsql",
    #[cfg(feature = "ext-pdo-sqlite")]
    "pdo\\sqlite",
    #[cfg(feature = "ext-pgsql")]
    "pgsql\\connection",
    #[cfg(feature = "ext-pgsql")]
    "pgsql\\lob",
    #[cfg(feature = "ext-pgsql")]
    "pgsql\\result",
    "random\\brokenrandomengineerror",
    "random\\engine\\mt19937",
    "random\\engine\\pcgoneseq128xslrr64",
    "random\\engine\\secure",
    "random\\engine\\xoshiro256starstar",
    "random\\randomerror",
    "random\\randomexception",
    "random\\randomizer",
    "reflectionconstant",
    "sensitiveparameter",
    "sensitiveparametervalue",
    "shmop",
    #[cfg(feature = "ext-soap")]
    "soap\\sdl",
    #[cfg(feature = "ext-soap")]
    "soap\\url",
    "socket",
    #[cfg(feature = "ext-sqlite3")]
    "sqlite3exception",
    "sysvmessagequeue",
    "sysvsemaphore",
    "sysvsharedmemory",
    "uri\\invaliduriexception",
    "uri\\rfc3986\\uri",
    "uri\\urierror",
    "uri\\uriexception",
    "uri\\whatwg\\invalidurlexception",
    "uri\\whatwg\\url",
    "uri\\whatwg\\urlvalidationerror",
    "weakmap",
    "weakreference",
    #[cfg(feature = "ext-xml")]
    "xmlparser",
];

pub(super) static VIRTUAL_PROPS: &[(&str, &str)] = &[
    ("bcmath\\number", "scale"),
    ("bcmath\\number", "value"),
    ("dateperiod", "current"),
    ("dateperiod", "end"),
    ("dateperiod", "include_end_date"),
    ("dateperiod", "include_start_date"),
    ("dateperiod", "interval"),
    ("dateperiod", "recurrences"),
    ("dateperiod", "start"),
    #[cfg(feature = "ext-dom")]
    ("dom\\attr", "localname"),
    #[cfg(feature = "ext-dom")]
    ("dom\\attr", "name"),
    #[cfg(feature = "ext-dom")]
    ("dom\\attr", "namespaceuri"),
    #[cfg(feature = "ext-dom")]
    ("dom\\attr", "ownerelement"),
    #[cfg(feature = "ext-dom")]
    ("dom\\attr", "prefix"),
    #[cfg(feature = "ext-dom")]
    ("dom\\attr", "specified"),
    #[cfg(feature = "ext-dom")]
    ("dom\\attr", "value"),
    #[cfg(feature = "ext-dom")]
    ("dom\\characterdata", "data"),
    #[cfg(feature = "ext-dom")]
    ("dom\\characterdata", "length"),
    #[cfg(feature = "ext-dom")]
    ("dom\\characterdata", "nextelementsibling"),
    #[cfg(feature = "ext-dom")]
    ("dom\\characterdata", "previouselementsibling"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "body"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "characterset"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "charset"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "childelementcount"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "doctype"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "documentelement"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "documenturi"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "firstelementchild"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "head"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "inputencoding"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "lastelementchild"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "title"),
    #[cfg(feature = "ext-dom")]
    ("dom\\document", "url"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documentfragment", "childelementcount"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documentfragment", "firstelementchild"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documentfragment", "lastelementchild"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documenttype", "entities"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documenttype", "internalsubset"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documenttype", "name"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documenttype", "notations"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documenttype", "publicid"),
    #[cfg(feature = "ext-dom")]
    ("dom\\documenttype", "systemid"),
    #[cfg(feature = "ext-dom")]
    ("dom\\dtdnamednodemap", "length"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "attributes"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "childelementcount"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "classname"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "firstelementchild"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "id"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "innerhtml"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "lastelementchild"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "localname"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "namespaceuri"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "nextelementsibling"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "outerhtml"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "prefix"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "previouselementsibling"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "substitutednodevalue"),
    #[cfg(feature = "ext-dom")]
    ("dom\\element", "tagname"),
    #[cfg(feature = "ext-dom")]
    ("dom\\entity", "notationname"),
    #[cfg(feature = "ext-dom")]
    ("dom\\entity", "publicid"),
    #[cfg(feature = "ext-dom")]
    ("dom\\entity", "systemid"),
    #[cfg(feature = "ext-dom")]
    ("dom\\htmlcollection", "length"),
    #[cfg(feature = "ext-dom")]
    ("dom\\namednodemap", "length"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "baseuri"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "childnodes"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "firstchild"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "isconnected"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "lastchild"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "nextsibling"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "nodename"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "nodetype"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "nodevalue"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "ownerdocument"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "parentelement"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "parentnode"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "previoussibling"),
    #[cfg(feature = "ext-dom")]
    ("dom\\node", "textcontent"),
    #[cfg(feature = "ext-dom")]
    ("dom\\nodelist", "length"),
    #[cfg(feature = "ext-dom")]
    ("dom\\notation", "publicid"),
    #[cfg(feature = "ext-dom")]
    ("dom\\notation", "systemid"),
    #[cfg(feature = "ext-dom")]
    ("dom\\processinginstruction", "target"),
    #[cfg(feature = "ext-dom")]
    ("dom\\text", "wholetext"),
    #[cfg(feature = "ext-dom")]
    ("dom\\tokenlist", "length"),
    #[cfg(feature = "ext-dom")]
    ("dom\\tokenlist", "value"),
    #[cfg(feature = "ext-dom")]
    ("dom\\xmldocument", "formatoutput"),
    #[cfg(feature = "ext-dom")]
    ("dom\\xmldocument", "xmlencoding"),
    #[cfg(feature = "ext-dom")]
    ("dom\\xmldocument", "xmlstandalone"),
    #[cfg(feature = "ext-dom")]
    ("dom\\xmldocument", "xmlversion"),
    #[cfg(feature = "ext-dom")]
    ("dom\\xpath", "document"),
    #[cfg(feature = "ext-dom")]
    ("dom\\xpath", "registernodenamespaces"),
    #[cfg(feature = "ext-dom")]
    ("domattr", "name"),
    #[cfg(feature = "ext-dom")]
    ("domattr", "ownerelement"),
    #[cfg(feature = "ext-dom")]
    ("domattr", "schematypeinfo"),
    #[cfg(feature = "ext-dom")]
    ("domattr", "specified"),
    #[cfg(feature = "ext-dom")]
    ("domattr", "value"),
    #[cfg(feature = "ext-dom")]
    ("domcharacterdata", "data"),
    #[cfg(feature = "ext-dom")]
    ("domcharacterdata", "length"),
    #[cfg(feature = "ext-dom")]
    ("domcharacterdata", "nextelementsibling"),
    #[cfg(feature = "ext-dom")]
    ("domcharacterdata", "previouselementsibling"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "actualencoding"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "childelementcount"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "config"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "doctype"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "documentelement"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "documenturi"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "encoding"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "firstelementchild"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "formatoutput"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "implementation"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "lastelementchild"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "preservewhitespace"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "recover"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "resolveexternals"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "standalone"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "stricterrorchecking"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "substituteentities"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "validateonparse"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "version"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "xmlencoding"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "xmlstandalone"),
    #[cfg(feature = "ext-dom")]
    ("domdocument", "xmlversion"),
    #[cfg(feature = "ext-dom")]
    ("domdocumentfragment", "childelementcount"),
    #[cfg(feature = "ext-dom")]
    ("domdocumentfragment", "firstelementchild"),
    #[cfg(feature = "ext-dom")]
    ("domdocumentfragment", "lastelementchild"),
    #[cfg(feature = "ext-dom")]
    ("domdocumenttype", "entities"),
    #[cfg(feature = "ext-dom")]
    ("domdocumenttype", "internalsubset"),
    #[cfg(feature = "ext-dom")]
    ("domdocumenttype", "name"),
    #[cfg(feature = "ext-dom")]
    ("domdocumenttype", "notations"),
    #[cfg(feature = "ext-dom")]
    ("domdocumenttype", "publicid"),
    #[cfg(feature = "ext-dom")]
    ("domdocumenttype", "systemid"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "childelementcount"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "classname"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "firstelementchild"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "id"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "lastelementchild"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "nextelementsibling"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "previouselementsibling"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "schematypeinfo"),
    #[cfg(feature = "ext-dom")]
    ("domelement", "tagname"),
    #[cfg(feature = "ext-dom")]
    ("domentity", "actualencoding"),
    #[cfg(feature = "ext-dom")]
    ("domentity", "encoding"),
    #[cfg(feature = "ext-dom")]
    ("domentity", "notationname"),
    #[cfg(feature = "ext-dom")]
    ("domentity", "publicid"),
    #[cfg(feature = "ext-dom")]
    ("domentity", "systemid"),
    #[cfg(feature = "ext-dom")]
    ("domentity", "version"),
    #[cfg(feature = "ext-dom")]
    ("domnamednodemap", "length"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "isconnected"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "localname"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "namespaceuri"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "nodename"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "nodetype"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "nodevalue"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "ownerdocument"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "parentelement"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "parentnode"),
    #[cfg(feature = "ext-dom")]
    ("domnamespacenode", "prefix"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "attributes"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "baseuri"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "childnodes"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "firstchild"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "isconnected"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "lastchild"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "localname"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "namespaceuri"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "nextsibling"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "nodename"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "nodetype"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "nodevalue"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "ownerdocument"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "parentelement"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "parentnode"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "prefix"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "previoussibling"),
    #[cfg(feature = "ext-dom")]
    ("domnode", "textcontent"),
    #[cfg(feature = "ext-dom")]
    ("domnodelist", "length"),
    #[cfg(feature = "ext-dom")]
    ("domnotation", "publicid"),
    #[cfg(feature = "ext-dom")]
    ("domnotation", "systemid"),
    #[cfg(feature = "ext-dom")]
    ("domprocessinginstruction", "data"),
    #[cfg(feature = "ext-dom")]
    ("domprocessinginstruction", "target"),
    #[cfg(feature = "ext-dom")]
    ("domtext", "wholetext"),
    #[cfg(feature = "ext-dom")]
    ("domxpath", "document"),
    #[cfg(feature = "ext-dom")]
    ("domxpath", "registernodenamespaces"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "attributecount"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "baseuri"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "depth"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "hasattributes"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "hasvalue"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "isdefault"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "isemptyelement"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "localname"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "name"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "namespaceuri"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "nodetype"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "prefix"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "value"),
    #[cfg(feature = "ext-xmlreader")]
    ("xmlreader", "xmllang"),
];

pub(super) static CONST_MODULES: &[(&str, &str)] = &[
    ("E_ERROR", "Core"),
    ("E_WARNING", "Core"),
    ("E_PARSE", "Core"),
    ("E_NOTICE", "Core"),
    ("E_CORE_ERROR", "Core"),
    ("E_CORE_WARNING", "Core"),
    ("E_COMPILE_ERROR", "Core"),
    ("E_COMPILE_WARNING", "Core"),
    ("E_USER_ERROR", "Core"),
    ("E_USER_WARNING", "Core"),
    ("E_USER_NOTICE", "Core"),
    ("E_STRICT", "Core"),
    ("E_RECOVERABLE_ERROR", "Core"),
    ("E_DEPRECATED", "Core"),
    ("E_USER_DEPRECATED", "Core"),
    ("E_ALL", "Core"),
    ("DEBUG_BACKTRACE_PROVIDE_OBJECT", "Core"),
    ("DEBUG_BACKTRACE_IGNORE_ARGS", "Core"),
    ("ZEND_THREAD_SAFE", "Core"),
    ("ZEND_DEBUG_BUILD", "Core"),
    ("ZEND_VM_KIND", "Core"),
    ("TRUE", "Core"),
    ("FALSE", "Core"),
    ("NULL", "Core"),
    ("CAL_GREGORIAN", "calendar"),
    ("CAL_JULIAN", "calendar"),
    ("CAL_JEWISH", "calendar"),
    ("CAL_FRENCH", "calendar"),
    ("CAL_NUM_CALS", "calendar"),
    ("CAL_DOW_DAYNO", "calendar"),
    ("CAL_DOW_SHORT", "calendar"),
    ("CAL_DOW_LONG", "calendar"),
    ("CAL_MONTH_GREGORIAN_SHORT", "calendar"),
    ("CAL_MONTH_GREGORIAN_LONG", "calendar"),
    ("CAL_MONTH_JULIAN_SHORT", "calendar"),
    ("CAL_MONTH_JULIAN_LONG", "calendar"),
    ("CAL_MONTH_JEWISH", "calendar"),
    ("CAL_MONTH_FRENCH", "calendar"),
    ("CAL_EASTER_DEFAULT", "calendar"),
    ("CAL_EASTER_ROMAN", "calendar"),
    ("CAL_EASTER_ALWAYS_GREGORIAN", "calendar"),
    ("CAL_EASTER_ALWAYS_JULIAN", "calendar"),
    ("CAL_JEWISH_ADD_ALAFIM_GERESH", "calendar"),
    ("CAL_JEWISH_ADD_ALAFIM", "calendar"),
    ("CAL_JEWISH_ADD_GERESHAYIM", "calendar"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_AUTOREFERER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_BINARYTRANSFER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_BUFFERSIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CAINFO", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CAPATH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CONNECTTIMEOUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_COOKIE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_COOKIEFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_COOKIEJAR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_COOKIESESSION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CRLF", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CUSTOMREQUEST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DNS_CACHE_TIMEOUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DNS_USE_GLOBAL_CACHE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_EGDSOCKET", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_ENCODING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FAILONERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FILETIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FOLLOWLOCATION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FORBID_REUSE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FRESH_CONNECT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTPAPPEND", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTPLISTONLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTPPORT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_USE_EPRT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_USE_EPSV", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HEADER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HEADERFUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HTTP200ALIASES", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HTTPGET", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HTTPHEADER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HTTPPROXYTUNNEL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HTTP_VERSION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_INFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_INFILESIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_INFILESIZE_LARGE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_INTERFACE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_KRB4LEVEL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_LOW_SPEED_LIMIT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_LOW_SPEED_TIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAXCONNECTS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAXREDIRS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_NETRC", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_NOBODY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_NOPROGRESS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_NOSIGNAL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PORT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_POST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_POSTFIELDS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_POSTQUOTE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PREQUOTE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PRIVATE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROGRESSFUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXYPORT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXYTYPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXYUSERPWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_QUOTE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RANDOM_FILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RANGE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_READDATA", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_READFUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_REFERER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RESUME_FROM", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RETURNTRANSFER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SHARE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLCERT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLCERTPASSWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLCERTTYPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLENGINE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLENGINE_DEFAULT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLKEY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLKEYPASSWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLKEYTYPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLVERSION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_CIPHER_LIST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_VERIFYHOST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_VERIFYPEER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_STDERR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TCP_KEEPCNT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TELNETOPTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TIMECONDITION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TIMEOUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TIMEVALUE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TRANSFERTEXT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_UNRESTRICTED_AUTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_UPLOAD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_URL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_USERAGENT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_USERPWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_VERBOSE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_WRITEFUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_WRITEHEADER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_XFERINFOFUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DEBUGFUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFOLLOW_ALL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFOLLOW_OBEYCODE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFOLLOW_FIRSTONLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_TEXT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_HEADER_IN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_DATA_IN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_DATA_OUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SSL_DATA_OUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SSL_DATA_IN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_ABORTED_BY_CALLBACK", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_BAD_CALLING_ORDER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_BAD_CONTENT_ENCODING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_BAD_DOWNLOAD_RESUME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_BAD_FUNCTION_ARGUMENT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_BAD_PASSWORD_ENTERED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_COULDNT_CONNECT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_COULDNT_RESOLVE_HOST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_COULDNT_RESOLVE_PROXY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FAILED_INIT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FILE_COULDNT_READ_FILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_ACCESS_DENIED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_BAD_DOWNLOAD_RESUME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_CANT_GET_HOST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_CANT_RECONNECT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_COULDNT_GET_SIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_COULDNT_RETR_FILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_COULDNT_SET_ASCII", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_COULDNT_SET_BINARY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_COULDNT_STOR_FILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_COULDNT_USE_REST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_PARTIAL_FILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_PORT_FAILED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_QUOTE_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_USER_PASSWORD_INCORRECT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_WEIRD_227_FORMAT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_WEIRD_PASS_REPLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_WEIRD_PASV_REPLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_WEIRD_SERVER_REPLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_WEIRD_USER_REPLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_WRITE_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FUNCTION_NOT_FOUND", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_GOT_NOTHING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_HTTP_NOT_FOUND", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_HTTP_PORT_FAILED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_HTTP_POST_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_HTTP_RANGE_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_HTTP_RETURNED_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_LDAP_CANNOT_BIND", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_LDAP_SEARCH_FAILED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_LIBRARY_NOT_FOUND", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_MALFORMAT_USER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_OBSOLETE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_OK", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_OPERATION_TIMEDOUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_OPERATION_TIMEOUTED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_OUT_OF_MEMORY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_PARTIAL_FILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_READ_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_RECV_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SEND_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SHARE_IN_USE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSL_CACERT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSL_CERTPROBLEM", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSL_CIPHER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSL_CONNECT_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSL_ENGINE_NOTFOUND", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSL_ENGINE_SETFAILED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSL_PEER_CERTIFICATE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSL_PINNEDPUBKEYNOTMATCH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_TELNET_OPTION_SYNTAX", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_TOO_MANY_REDIRECTS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_UNKNOWN_TELNET_OPTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_UNSUPPORTED_PROTOCOL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_URL_MALFORMAT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_URL_MALFORMAT_USER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_WRITE_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CONNECT_TIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CONTENT_LENGTH_DOWNLOAD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CONTENT_LENGTH_UPLOAD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CONTENT_TYPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_EFFECTIVE_URL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_FILETIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_HEADER_OUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_HEADER_SIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_HTTP_CODE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_LASTONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_NAMELOOKUP_TIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PRETRANSFER_TIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PRIVATE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_REDIRECT_COUNT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_REDIRECT_TIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_REQUEST_SIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SIZE_DOWNLOAD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SIZE_UPLOAD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SPEED_DOWNLOAD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SPEED_UPLOAD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SSL_VERIFYRESULT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_STARTTRANSFER_TIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_TOTAL_TIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_EFFECTIVE_METHOD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CAPATH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CAINFO", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_HTTPAUTH_USED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PROXYAUTH_USED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMSG_DONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLVERSION_NOW", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLM_BAD_EASY_HANDLE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLM_BAD_HANDLE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLM_CALL_MULTI_PERFORM", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLM_INTERNAL_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLM_OK", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLM_OUT_OF_MEMORY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLM_ADDED_ALREADY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROXY_HTTP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROXY_SOCKS4", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROXY_SOCKS5", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSHOPT_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSHOPT_SHARE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSHOPT_UNSHARE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_HTTP_VERSION_1_0", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_HTTP_VERSION_1_1", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_HTTP_VERSION_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_LOCK_DATA_COOKIE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_LOCK_DATA_DNS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_LOCK_DATA_SSL_SESSION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_NETRC_IGNORED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_NETRC_OPTIONAL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_NETRC_REQUIRED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_DEFAULT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_SSLv2", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_SSLv3", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_TLSv1", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_TIMECOND_IFMODSINCE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_TIMECOND_IFUNMODSINCE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_TIMECOND_LASTMOD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_TIMECOND_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_ASYNCHDNS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_CONV", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_DEBUG", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_GSSNEGOTIATE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_IDN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_IPV6", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_KERBEROS4", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_LARGEFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_LIBZ", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_NTLM", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_SPNEGO", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_SSL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_SSPI", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HTTPAUTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_ANY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_ANYSAFE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_BASIC", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_DIGEST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_GSSNEGOTIATE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_NTLM", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_HTTP_CONNECTCODE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_CREATE_MISSING_DIRS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXYAUTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FILESIZE_EXCEEDED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_LDAP_INVALID_URL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_HTTPAUTH_AVAIL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_RESPONSE_CODE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PROXYAUTH_AVAIL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_RESPONSE_TIMEOUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SERVER_RESPONSE_TIMEOUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_IPRESOLVE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAXFILESIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_IPRESOLVE_V4", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_IPRESOLVE_V6", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_IPRESOLVE_WHATEVER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_FTP_SSL_FAILED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPSSL_ALL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPSSL_CONTROL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPSSL_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPSSL_TRY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_SSL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_NETRC_FILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAXFILESIZE_LARGE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TCP_NODELAY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPAUTH_DEFAULT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPAUTH_SSL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPAUTH_TLS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTPSSLAUTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_ACCOUNT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_OS_ERRNO", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_NUM_CONNECTS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SSL_ENGINES", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_COOKIELIST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_COOKIELIST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_IGNORE_CONTENT_LENGTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_SKIP_PASV_IP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_FILEMETHOD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CONNECT_ONLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_LOCALPORT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_LOCALPORTRANGE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPMETHOD_DEFAULT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPMETHOD_MULTICWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPMETHOD_NOCWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPMETHOD_SINGLECWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_FTP_ENTRY_PATH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_ALTERNATIVE_TO_USER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAX_RECV_SPEED_LARGE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAX_SEND_SPEED_LARGE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSL_CACERT_BADFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_SESSIONID_CACHE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMOPT_PIPELINING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_SSH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_SSL_CCC", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSH_AUTH_TYPES", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSH_PRIVATE_KEYFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSH_PUBLIC_KEYFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPSSL_CCC_ACTIVE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPSSL_CCC_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTPSSL_CCC_PASSIVE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CONNECTTIMEOUT_MS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HTTP_CONTENT_DECODING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HTTP_TRANSFER_DECODING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TIMEOUT_MS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMOPT_MAXCONNECTS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_KRBLEVEL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_NEW_DIRECTORY_PERMS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_NEW_FILE_PERMS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_APPEND", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DIRLISTONLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_USE_SSL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLUSESSL_ALL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLUSESSL_CONTROL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLUSESSL_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLUSESSL_TRY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSH_HOST_PUBLIC_KEY_MD5", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_TRANSFER_MODE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPAUSE_ALL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPAUSE_CONT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPAUSE_RECV", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPAUSE_RECV_CONT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPAUSE_SEND", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPAUSE_SEND_CONT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_READFUNC_PAUSE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_WRITEFUNC_PAUSE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROXY_SOCKS4A", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROXY_SOCKS5_HOSTNAME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_REDIRECT_URL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_APPCONNECT_TIME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PRIMARY_IP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_ADDRESS_SCOPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CRLFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_ISSUERCERT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_KEYPASSWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSH_AUTH_ANY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSH_AUTH_DEFAULT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSH_AUTH_HOST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSH_AUTH_KEYBOARD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSH_AUTH_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSH_AUTH_PASSWORD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSH_AUTH_PUBLICKEY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CERTINFO", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CERTINFO", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PASSWORD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_POSTREDIR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXYPASSWORD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXYUSERNAME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_USERNAME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_REDIR_POST_301", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_REDIR_POST_302", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_REDIR_POST_ALL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_DIGEST_IE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CONDITION_UNMET", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_NOPROXY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROTOCOLS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_REDIR_PROTOCOLS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SOCKS5_GSSAPI_NEC", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SOCKS5_GSSAPI_SERVICE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TFTP_BLKSIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_ALL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_DICT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_FILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_FTP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_FTPS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_HTTP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_HTTPS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_LDAP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_LDAPS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_SCP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_SFTP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_TELNET", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_TFTP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROXY_HTTP_1_0", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTP_CREATE_DIR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTP_CREATE_DIR_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLFTP_CREATE_DIR_RETRY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_CURLDEBUG", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSH_KNOWNHOSTS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLKHMATCH_OK", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLKHMATCH_MISMATCH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLKHMATCH_MISSING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLKHMATCH_LAST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_RTSP_CLIENT_CSEQ", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_RTSP_CSEQ_RECV", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_RTSP_SERVER_CSEQ", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_RTSP_SESSION_ID", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FTP_USE_PRET", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAIL_FROM", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAIL_RCPT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RTSP_CLIENT_CSEQ", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RTSP_REQUEST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RTSP_SERVER_CSEQ", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RTSP_SESSION_ID", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RTSP_STREAM_URI", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RTSP_TRANSPORT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_IMAP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_IMAPS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_POP3", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_POP3S", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_RTSP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_SMTP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_SMTPS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_ANNOUNCE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_DESCRIBE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_GET_PARAMETER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_OPTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_PAUSE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_PLAY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_RECEIVE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_RECORD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_SET_PARAMETER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_SETUP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_RTSPREQ_TEARDOWN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_LOCAL_IP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_LOCAL_PORT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PRIMARY_PORT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_FNMATCH_FUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_WILDCARDMATCH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_RTMP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_RTMPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_RTMPS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_RTMPT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_RTMPTE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_RTMPTS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_FNMATCHFUNC_FAIL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_FNMATCHFUNC_MATCH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_FNMATCHFUNC_NOMATCH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_GOPHER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_ONLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_RESOLVE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TLSAUTH_PASSWORD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TLSAUTH_TYPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TLSAUTH_USERNAME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_TLSAUTH_SRP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_TLSAUTH_SRP", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_ACCEPT_ENCODING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TRANSFER_ENCODING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_NTLM_WB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLGSSAPI_DELEGATION_FLAG", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLGSSAPI_DELEGATION_POLICY_FLAG", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_GSSAPI_DELEGATION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_NTLM_WB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_ACCEPTTIMEOUT_MS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DNS_SERVERS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAIL_AUTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_OPTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TCP_KEEPALIVE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TCP_KEEPIDLE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TCP_KEEPINTVL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSLOPT_ALLOW_BEAST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_REDIR_POST_303", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSH_AUTH_AGENT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMOPT_CHUNK_LENGTH_PENALTY_SIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMOPT_CONTENT_LENGTH_PENALTY_SIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMOPT_MAX_HOST_CONNECTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMOPT_MAX_PIPELINE_LENGTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMOPT_MAX_TOTAL_CONNECTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SASL_IR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DNS_INTERFACE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DNS_LOCAL_IP4", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DNS_LOCAL_IP6", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_XOAUTH2_BEARER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_HTTP_VERSION_2_0", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_HTTP2", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_LOGIN_OPTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_TLSv1_0", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_TLSv1_1", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_TLSv1_2", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_EXPECT_100_TIMEOUT_MS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_ENABLE_ALPN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_ENABLE_NPN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLHEADER_SEPARATE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLHEADER_UNIFIED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HEADEROPT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXYHEADER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_NEGOTIATE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_GSSAPI", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PINNEDPUBLICKEY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_UNIX_SOCKET_PATH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_SMB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_SMBS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_KERBEROS5", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_UNIX_SOCKETS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_VERIFYSTATUS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PATH_AS_IS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_FALSESTART", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_HTTP_VERSION_2", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PIPEWAIT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SERVICE_NAME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SERVICE_NAME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPIPE_NOTHING", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPIPE_HTTP1", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPIPE_MULTIPLEX", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSLOPT_NO_REVOKE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DEFAULT_PROTOCOL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_STREAM_WEIGHT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMOPT_PUSHFUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_PUSH_OK", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_PUSH_DENY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_HTTP_VERSION_2TLS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_PSL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TFTP_NO_OPTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_HTTP_VERSION_2_PRIOR_KNOWLEDGE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CONNECT_TO", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TCP_FASTOPEN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_HTTP_VERSION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_WEIRD_SERVER_REPLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_KEEP_SENDING_ON_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_TLSv1_3", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_HTTPS_PROXY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PROTOCOL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PROXY_SSL_VERIFYRESULT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SCHEME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PRE_PROXY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_CAINFO", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_CAPATH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_CRLFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_KEYPASSWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_PINNEDPUBLICKEY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSL_CIPHER_LIST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSL_OPTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSL_VERIFYHOST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSL_VERIFYPEER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSLCERT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSLCERTTYPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSLKEY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSLKEYTYPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSLVERSION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_TLSAUTH_PASSWORD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_TLSAUTH_TYPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_TLSAUTH_USERNAME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROXY_HTTPS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_MAX_READ_SIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_ABSTRACT_UNIX_SOCKET", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_MAX_DEFAULT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_MAX_NONE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_MAX_TLSv1_0", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_MAX_TLSv1_1", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_MAX_TLSv1_2", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_SSLVERSION_MAX_TLSv1_3", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SUPPRESS_CONNECT_HEADERS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_GSSAPI", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CONTENT_LENGTH_DOWNLOAD_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CONTENT_LENGTH_UPLOAD_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SIZE_DOWNLOAD_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SIZE_UPLOAD_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SPEED_DOWNLOAD_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_SPEED_UPLOAD_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_REQUEST_TARGET", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SOCKS5_AUTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSH_COMPRESSION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_MULTI_SSL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_BROTLI", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_LOCK_DATA_CONNECT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSH_AUTH_GSSAPI", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_FILETIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HAPPY_EYEBALLS_TIMEOUT_MS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TIMEVALUE_LARGE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DNS_SHUFFLE_ADDRESSES", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HAPROXYPROTOCOL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_LOCK_DATA_PSL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_BEARER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_QUEUE_TIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_APPCONNECT_TIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CONNECT_TIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_NAMELOOKUP_TIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PRETRANSFER_TIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_REDIRECT_TIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_STARTTRANSFER_TIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_TOTAL_TIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_USED_PROXY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_POSTTRANSFER_TIME_T", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_CONN_ID", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DISALLOW_USERNAME_IN_URL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_TLS13_CIPHERS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_TLS13_CIPHERS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DOH_URL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_UPKEEP_INTERVAL_MS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_UPLOAD_BUFFERSIZE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HTTP09_ALLOWED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLALTSVC_H1", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLALTSVC_H2", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLALTSVC_H3", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLALTSVC_READONLYFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_ALTSVC", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_ALTSVC_CTRL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_ALTSVC", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAXAGE_CONN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SASL_AUTHZID", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_HTTP3", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_RETRY_AFTER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_HTTP_VERSION_3", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMOPT_MAX_CONCURRENT_STREAMS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSLOPT_NO_PARTIALCHAIN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAIL_RCPT_ALLLOWFAILS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSLOPT_REVOKE_BEST_EFFORT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_ISSUERCERT_BLOB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_ISSUERCERT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_ISSUERCERT_BLOB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSLCERT_BLOB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_SSLKEY_BLOB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLCERT_BLOB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSLKEY_BLOB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPROTO_MQTT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSLOPT_NATIVE_CA", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_UNICODE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_ZSTD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLE_PROXY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_PROXY_ERROR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_EC_CURVES", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSL_SIGNATURE_ALGORITHMS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_BAD_ADDRESS_TYPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_BAD_VERSION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_CLOSED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_GSSAPI", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_GSSAPI_PERMSG", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_GSSAPI_PROTECTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_IDENTD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_IDENTD_DIFFER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_LONG_HOSTNAME", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_LONG_PASSWD", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_LONG_USER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_NO_AUTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_OK", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_RECV_ADDRESS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_RECV_AUTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_RECV_CONNECT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_RECV_REQACK", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REPLY_ADDRESS_TYPE_NOT_SUPPORTED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REPLY_COMMAND_NOT_SUPPORTED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REPLY_CONNECTION_REFUSED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REPLY_GENERAL_SERVER_FAILURE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REPLY_HOST_UNREACHABLE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REPLY_NETWORK_UNREACHABLE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REPLY_NOT_ALLOWED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REPLY_TTL_EXPIRED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REPLY_UNASSIGNED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_REQUEST_FAILED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_RESOLVE_HOST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_SEND_AUTH", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_SEND_CONNECT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_SEND_REQUEST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_UNKNOWN_FAIL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_UNKNOWN_MODE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLPX_USER_REJECTED", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLHSTS_ENABLE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLHSTS_READONLYFILE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HSTS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_HSTS_CTRL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_HSTS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLAUTH_AWS_SIGV4", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_AWS_SIGV4", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLINFO_REFERER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DOH_SSL_VERIFYHOST", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DOH_SSL_VERIFYPEER", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_DOH_SSL_VERIFYSTATUS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_VERSION_GSASL", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CAINFO_BLOB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROXY_CAINFO_BLOB", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLSSLOPT_AUTO_CLIENT_CERT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MAXLIFETIME_CONN", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSH_HOST_PUBLIC_KEY_SHA256", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PREREQFUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_PREREQFUNC_OK", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_PREREQFUNC_ABORT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_MIME_OPTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLMIMEOPT_FORMESCAPE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SSH_HOSTKEYFUNCTION", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_PROTOCOLS_STR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_REDIR_PROTOCOLS_STR", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_WS_OPTIONS", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLWS_RAW_MODE", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_CA_CACHE_TIMEOUT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_QUICK_EXIT", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURL_HTTP_VERSION_3ONLY", "curl"),
    #[cfg(feature = "ext-curl")]
    ("CURLOPT_SAFE_UPLOAD", "curl"),
    ("DATE_ATOM", "date"),
    ("DATE_COOKIE", "date"),
    ("DATE_ISO8601", "date"),
    ("DATE_ISO8601_EXPANDED", "date"),
    ("DATE_RFC822", "date"),
    ("DATE_RFC850", "date"),
    ("DATE_RFC1036", "date"),
    ("DATE_RFC1123", "date"),
    ("DATE_RFC7231", "date"),
    ("DATE_RFC2822", "date"),
    ("DATE_RFC3339", "date"),
    ("DATE_RFC3339_EXTENDED", "date"),
    ("DATE_RSS", "date"),
    ("DATE_W3C", "date"),
    ("SUNFUNCS_RET_TIMESTAMP", "date"),
    ("SUNFUNCS_RET_STRING", "date"),
    ("SUNFUNCS_RET_DOUBLE", "date"),
    ("DBA_LMDB_USE_SUB_DIR", "dba"),
    ("DBA_LMDB_NO_SUB_DIR", "dba"),
    #[cfg(feature = "ext-dom")]
    ("XML_ELEMENT_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_TEXT_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_CDATA_SECTION_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ENTITY_REF_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ENTITY_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_PI_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_COMMENT_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_DOCUMENT_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_DOCUMENT_TYPE_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_DOCUMENT_FRAG_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_NOTATION_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_HTML_DOCUMENT_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_DTD_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ELEMENT_DECL_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_DECL_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ENTITY_DECL_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_NAMESPACE_DECL_NODE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_LOCAL_NAMESPACE", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_CDATA", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_ID", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_IDREF", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_IDREFS", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_ENTITY", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_NMTOKEN", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_NMTOKENS", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_ENUMERATION", "dom"),
    #[cfg(feature = "ext-dom")]
    ("XML_ATTRIBUTE_NOTATION", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_PHP_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_INDEX_SIZE_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOMSTRING_SIZE_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_HIERARCHY_REQUEST_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_WRONG_DOCUMENT_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_INVALID_CHARACTER_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_NO_DATA_ALLOWED_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_NO_MODIFICATION_ALLOWED_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_NOT_FOUND_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_NOT_SUPPORTED_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_INUSE_ATTRIBUTE_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_INVALID_STATE_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_SYNTAX_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_INVALID_MODIFICATION_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_NAMESPACE_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_INVALID_ACCESS_ERR", "dom"),
    #[cfg(feature = "ext-dom")]
    ("DOM_VALIDATION_ERR", "dom"),
    ("EXIF_USE_MBSTRING", "exif"),
    ("FILEINFO_NONE", "fileinfo"),
    ("FILEINFO_SYMLINK", "fileinfo"),
    ("FILEINFO_MIME", "fileinfo"),
    ("FILEINFO_MIME_TYPE", "fileinfo"),
    ("FILEINFO_MIME_ENCODING", "fileinfo"),
    ("FILEINFO_DEVICES", "fileinfo"),
    ("FILEINFO_CONTINUE", "fileinfo"),
    ("FILEINFO_PRESERVE_ATIME", "fileinfo"),
    ("FILEINFO_RAW", "fileinfo"),
    ("FILEINFO_APPLE", "fileinfo"),
    ("FILEINFO_EXTENSION", "fileinfo"),
    ("INPUT_POST", "filter"),
    ("INPUT_GET", "filter"),
    ("INPUT_COOKIE", "filter"),
    ("INPUT_ENV", "filter"),
    ("INPUT_SERVER", "filter"),
    ("FILTER_FLAG_NONE", "filter"),
    ("FILTER_REQUIRE_SCALAR", "filter"),
    ("FILTER_REQUIRE_ARRAY", "filter"),
    ("FILTER_FORCE_ARRAY", "filter"),
    ("FILTER_NULL_ON_FAILURE", "filter"),
    ("FILTER_THROW_ON_FAILURE", "filter"),
    ("FILTER_VALIDATE_INT", "filter"),
    ("FILTER_VALIDATE_BOOLEAN", "filter"),
    ("FILTER_VALIDATE_BOOL", "filter"),
    ("FILTER_VALIDATE_FLOAT", "filter"),
    ("FILTER_VALIDATE_REGEXP", "filter"),
    ("FILTER_VALIDATE_DOMAIN", "filter"),
    ("FILTER_VALIDATE_URL", "filter"),
    ("FILTER_VALIDATE_EMAIL", "filter"),
    ("FILTER_VALIDATE_IP", "filter"),
    ("FILTER_VALIDATE_MAC", "filter"),
    ("FILTER_DEFAULT", "filter"),
    ("FILTER_UNSAFE_RAW", "filter"),
    ("FILTER_SANITIZE_STRING", "filter"),
    ("FILTER_SANITIZE_STRIPPED", "filter"),
    ("FILTER_SANITIZE_ENCODED", "filter"),
    ("FILTER_SANITIZE_SPECIAL_CHARS", "filter"),
    ("FILTER_SANITIZE_FULL_SPECIAL_CHARS", "filter"),
    ("FILTER_SANITIZE_EMAIL", "filter"),
    ("FILTER_SANITIZE_URL", "filter"),
    ("FILTER_SANITIZE_NUMBER_INT", "filter"),
    ("FILTER_SANITIZE_NUMBER_FLOAT", "filter"),
    ("FILTER_SANITIZE_ADD_SLASHES", "filter"),
    ("FILTER_CALLBACK", "filter"),
    ("FILTER_FLAG_ALLOW_OCTAL", "filter"),
    ("FILTER_FLAG_ALLOW_HEX", "filter"),
    ("FILTER_FLAG_STRIP_LOW", "filter"),
    ("FILTER_FLAG_STRIP_HIGH", "filter"),
    ("FILTER_FLAG_STRIP_BACKTICK", "filter"),
    ("FILTER_FLAG_ENCODE_LOW", "filter"),
    ("FILTER_FLAG_ENCODE_HIGH", "filter"),
    ("FILTER_FLAG_ENCODE_AMP", "filter"),
    ("FILTER_FLAG_NO_ENCODE_QUOTES", "filter"),
    ("FILTER_FLAG_EMPTY_STRING_NULL", "filter"),
    ("FILTER_FLAG_ALLOW_FRACTION", "filter"),
    ("FILTER_FLAG_ALLOW_THOUSAND", "filter"),
    ("FILTER_FLAG_ALLOW_SCIENTIFIC", "filter"),
    ("FILTER_FLAG_PATH_REQUIRED", "filter"),
    ("FILTER_FLAG_QUERY_REQUIRED", "filter"),
    ("FILTER_FLAG_IPV4", "filter"),
    ("FILTER_FLAG_IPV6", "filter"),
    ("FILTER_FLAG_NO_RES_RANGE", "filter"),
    ("FILTER_FLAG_NO_PRIV_RANGE", "filter"),
    ("FILTER_FLAG_GLOBAL_RANGE", "filter"),
    ("FILTER_FLAG_HOSTNAME", "filter"),
    ("FILTER_FLAG_EMAIL_UNICODE", "filter"),
    ("FTP_ASCII", "ftp"),
    ("FTP_TEXT", "ftp"),
    ("FTP_BINARY", "ftp"),
    ("FTP_IMAGE", "ftp"),
    ("FTP_AUTORESUME", "ftp"),
    ("FTP_TIMEOUT_SEC", "ftp"),
    ("FTP_AUTOSEEK", "ftp"),
    ("FTP_USEPASVADDRESS", "ftp"),
    ("FTP_FAILED", "ftp"),
    ("FTP_FINISHED", "ftp"),
    ("FTP_MOREDATA", "ftp"),
    #[cfg(feature = "ext-gd")]
    ("IMG_AVIF", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_GIF", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_JPG", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_JPEG", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_PNG", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_WBMP", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_XPM", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_WEBP", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_BMP", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_TGA", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_WEBP_LOSSLESS", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_COLOR_TILED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_COLOR_STYLED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_COLOR_BRUSHED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_COLOR_STYLEDBRUSHED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_COLOR_TRANSPARENT", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_ARC_ROUNDED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_ARC_PIE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_ARC_CHORD", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_ARC_NOFILL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_ARC_EDGED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_GD2_RAW", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_GD2_COMPRESSED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FLIP_HORIZONTAL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FLIP_VERTICAL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FLIP_BOTH", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_EFFECT_REPLACE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_EFFECT_ALPHABLEND", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_EFFECT_NORMAL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_EFFECT_OVERLAY", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_EFFECT_MULTIPLY", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_CROP_DEFAULT", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_CROP_TRANSPARENT", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_CROP_BLACK", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_CROP_WHITE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_CROP_SIDES", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_CROP_THRESHOLD", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_BELL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_BESSEL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_BILINEAR_FIXED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_BICUBIC", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_BICUBIC_FIXED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_BLACKMAN", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_BOX", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_BSPLINE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_CATMULLROM", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_GAUSSIAN", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_GENERALIZED_CUBIC", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_HERMITE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_HAMMING", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_HANNING", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_MITCHELL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_POWER", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_QUADRATIC", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_SINC", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_NEAREST_NEIGHBOUR", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_WEIGHTED4", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_TRIANGLE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_AFFINE_TRANSLATE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_AFFINE_SCALE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_AFFINE_ROTATE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_AFFINE_SHEAR_HORIZONTAL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_AFFINE_SHEAR_VERTICAL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("GD_BUNDLED", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_NEGATE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_GRAYSCALE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_BRIGHTNESS", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_CONTRAST", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_COLORIZE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_EDGEDETECT", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_GAUSSIAN_BLUR", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_SELECTIVE_BLUR", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_EMBOSS", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_MEAN_REMOVAL", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_SMOOTH", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_PIXELATE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("IMG_FILTER_SCATTER", "gd"),
    #[cfg(feature = "ext-gd")]
    ("GD_VERSION", "gd"),
    #[cfg(feature = "ext-gd")]
    ("GD_MAJOR_VERSION", "gd"),
    #[cfg(feature = "ext-gd")]
    ("GD_MINOR_VERSION", "gd"),
    #[cfg(feature = "ext-gd")]
    ("GD_RELEASE_VERSION", "gd"),
    #[cfg(feature = "ext-gd")]
    ("GD_EXTRA_VERSION", "gd"),
    #[cfg(feature = "ext-gd")]
    ("PNG_NO_FILTER", "gd"),
    #[cfg(feature = "ext-gd")]
    ("PNG_FILTER_NONE", "gd"),
    #[cfg(feature = "ext-gd")]
    ("PNG_FILTER_SUB", "gd"),
    #[cfg(feature = "ext-gd")]
    ("PNG_FILTER_UP", "gd"),
    #[cfg(feature = "ext-gd")]
    ("PNG_FILTER_AVG", "gd"),
    #[cfg(feature = "ext-gd")]
    ("PNG_FILTER_PAETH", "gd"),
    #[cfg(feature = "ext-gd")]
    ("PNG_ALL_FILTERS", "gd"),
    ("GMP_ROUND_ZERO", "gmp"),
    ("GMP_ROUND_PLUSINF", "gmp"),
    ("GMP_ROUND_MINUSINF", "gmp"),
    ("GMP_MPIR_VERSION", "gmp"),
    ("GMP_VERSION", "gmp"),
    ("GMP_MSW_FIRST", "gmp"),
    ("GMP_LSW_FIRST", "gmp"),
    ("GMP_LITTLE_ENDIAN", "gmp"),
    ("GMP_BIG_ENDIAN", "gmp"),
    ("GMP_NATIVE_ENDIAN", "gmp"),
    ("HASH_HMAC", "hash"),
    ("MHASH_CRC32", "hash"),
    ("MHASH_MD5", "hash"),
    ("MHASH_SHA1", "hash"),
    ("MHASH_HAVAL256", "hash"),
    ("MHASH_RIPEMD160", "hash"),
    ("MHASH_TIGER", "hash"),
    ("MHASH_GOST", "hash"),
    ("MHASH_CRC32B", "hash"),
    ("MHASH_HAVAL224", "hash"),
    ("MHASH_HAVAL192", "hash"),
    ("MHASH_HAVAL160", "hash"),
    ("MHASH_HAVAL128", "hash"),
    ("MHASH_TIGER128", "hash"),
    ("MHASH_TIGER160", "hash"),
    ("MHASH_MD4", "hash"),
    ("MHASH_SHA256", "hash"),
    ("MHASH_ADLER32", "hash"),
    ("MHASH_SHA224", "hash"),
    ("MHASH_SHA512", "hash"),
    ("MHASH_SHA384", "hash"),
    ("MHASH_WHIRLPOOL", "hash"),
    ("MHASH_RIPEMD128", "hash"),
    ("MHASH_RIPEMD256", "hash"),
    ("MHASH_RIPEMD320", "hash"),
    ("MHASH_SNEFRU256", "hash"),
    ("MHASH_MD2", "hash"),
    ("MHASH_FNV132", "hash"),
    ("MHASH_FNV1A32", "hash"),
    ("MHASH_FNV164", "hash"),
    ("MHASH_FNV1A64", "hash"),
    ("MHASH_JOAAT", "hash"),
    ("MHASH_CRC32C", "hash"),
    ("MHASH_MURMUR3A", "hash"),
    ("MHASH_MURMUR3C", "hash"),
    ("MHASH_MURMUR3F", "hash"),
    ("MHASH_XXH32", "hash"),
    ("MHASH_XXH64", "hash"),
    ("MHASH_XXH3", "hash"),
    ("MHASH_XXH128", "hash"),
    ("ICONV_IMPL", "iconv"),
    ("ICONV_VERSION", "iconv"),
    ("ICONV_MIME_DECODE_STRICT", "iconv"),
    ("ICONV_MIME_DECODE_CONTINUE_ON_ERROR", "iconv"),
    #[cfg(feature = "ext-intl")]
    ("ULOC_ACTUAL_LOCALE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("ULOC_VALID_LOCALE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_USING_FALLBACK_WARNING", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ERROR_WARNING_START", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_USING_DEFAULT_WARNING", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_SAFECLONE_ALLOCATED_WARNING", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_STATE_OLD_WARNING", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_STRING_NOT_TERMINATED_WARNING", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_SORT_KEY_TOO_SHORT_WARNING", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_AMBIGUOUS_ALIAS_WARNING", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_DIFFERENT_UCA_VERSION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ERROR_WARNING_LIMIT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ZERO_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ILLEGAL_ARGUMENT_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MISSING_RESOURCE_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVALID_FORMAT_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_FILE_ACCESS_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INTERNAL_PROGRAM_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MESSAGE_PARSE_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MEMORY_ALLOCATION_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INDEX_OUTOFBOUNDS_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_PARSE_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVALID_CHAR_FOUND", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_TRUNCATED_CHAR_FOUND", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ILLEGAL_CHAR_FOUND", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVALID_TABLE_FORMAT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVALID_TABLE_FILE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BUFFER_OVERFLOW_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNSUPPORTED_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_RESOURCE_TYPE_MISMATCH", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ILLEGAL_ESCAPE_SEQUENCE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNSUPPORTED_ESCAPE_SEQUENCE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_NO_SPACE_AVAILABLE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_CE_NOT_FOUND_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_PRIMARY_TOO_LONG_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_STATE_TOO_OLD_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_TOO_MANY_ALIASES_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ENUM_OUT_OF_SYNC_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVARIANT_CONVERSION_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVALID_STATE_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_COLLATOR_VERSION_MISMATCH", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_USELESS_COLLATOR_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_NO_WRITE_PERMISSION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_STANDARD_ERROR_LIMIT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BAD_VARIABLE_DEFINITION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_PARSE_ERROR_START", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MALFORMED_RULE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MALFORMED_SET", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MALFORMED_SYMBOL_REFERENCE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MALFORMED_UNICODE_ESCAPE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MALFORMED_VARIABLE_DEFINITION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MALFORMED_VARIABLE_REFERENCE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MISMATCHED_SEGMENT_DELIMITERS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MISPLACED_ANCHOR_START", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MISPLACED_CURSOR_OFFSET", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MISPLACED_QUANTIFIER", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MISSING_OPERATOR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MISSING_SEGMENT_CLOSE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_ANTE_CONTEXTS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_CURSORS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_POST_CONTEXTS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_TRAILING_BACKSLASH", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNDEFINED_SEGMENT_REFERENCE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNDEFINED_VARIABLE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNQUOTED_SPECIAL", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNTERMINATED_QUOTE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_RULE_MASK_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MISPLACED_COMPOUND_FILTER", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_COMPOUND_FILTERS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVALID_RBT_SYNTAX", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVALID_PROPERTY_PATTERN", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MALFORMED_PRAGMA", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNCLOSED_SEGMENT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ILLEGAL_CHAR_IN_SEGMENT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_VARIABLE_RANGE_EXHAUSTED", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_VARIABLE_RANGE_OVERLAP", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ILLEGAL_CHARACTER", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INTERNAL_TRANSLITERATOR_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVALID_ID", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_INVALID_FUNCTION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_PARSE_ERROR_LIMIT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNEXPECTED_TOKEN", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_FMT_PARSE_ERROR_START", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_DECIMAL_SEPARATORS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_DECIMAL_SEPERATORS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_EXPONENTIAL_SYMBOLS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MALFORMED_EXPONENTIAL_PATTERN", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_PERCENT_SYMBOLS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_PERMILL_SYMBOLS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_MULTIPLE_PAD_SPECIFIERS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_PATTERN_SYNTAX_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ILLEGAL_PAD_POSITION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNMATCHED_BRACES", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNSUPPORTED_PROPERTY", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_UNSUPPORTED_ATTRIBUTE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_FMT_PARSE_ERROR_LIMIT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_INTERNAL_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_ERROR_START", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_HEX_DIGITS_EXPECTED", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_SEMICOLON_EXPECTED", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_RULE_SYNTAX", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_UNCLOSED_SET", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_ASSIGN_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_VARIABLE_REDFINITION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_MISMATCHED_PAREN", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_NEW_LINE_IN_QUOTED_STRING", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_UNDEFINED_VARIABLE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_INIT_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_RULE_EMPTY_SET", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_UNRECOGNIZED_OPTION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_MALFORMED_RULE_TAG", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_BRK_ERROR_LIMIT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_INTERNAL_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_ERROR_START", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_RULE_SYNTAX", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_INVALID_STATE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_BAD_ESCAPE_SEQUENCE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_PROPERTY_SYNTAX", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_UNIMPLEMENTED", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_MISMATCHED_PAREN", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_NUMBER_TOO_BIG", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_BAD_INTERVAL", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_MAX_LT_MIN", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_INVALID_BACK_REF", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_INVALID_FLAG", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_LOOK_BEHIND_LIMIT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_SET_CONTAINS_STRING", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_REGEX_ERROR_LIMIT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_PROHIBITED_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_ERROR_START", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_UNASSIGNED_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_CHECK_BIDI_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_STD3_ASCII_RULES_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_ACE_PREFIX_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_VERIFICATION_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_LABEL_TOO_LONG_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_ZERO_LENGTH_LABEL_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_DOMAIN_NAME_TOO_LONG_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_IDNA_ERROR_LIMIT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_STRINGPREP_PROHIBITED_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_STRINGPREP_UNASSIGNED_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_STRINGPREP_CHECK_BIDI_ERROR", "intl"),
    #[cfg(feature = "ext-intl")]
    ("U_ERROR_LIMIT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("INTL_MAX_LOCALE_LEN", "intl"),
    #[cfg(feature = "ext-intl")]
    ("INTL_ICU_VERSION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("INTL_ICU_DATA_VERSION", "intl"),
    #[cfg(feature = "ext-intl")]
    ("GRAPHEME_EXTR_COUNT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("GRAPHEME_EXTR_MAXBYTES", "intl"),
    #[cfg(feature = "ext-intl")]
    ("GRAPHEME_EXTR_MAXCHARS", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_DEFAULT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ALLOW_UNASSIGNED", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_USE_STD3_RULES", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_CHECK_BIDI", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_CHECK_CONTEXTJ", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_NONTRANSITIONAL_TO_ASCII", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_NONTRANSITIONAL_TO_UNICODE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("INTL_IDNA_VARIANT_UTS46", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_EMPTY_LABEL", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_LABEL_TOO_LONG", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_DOMAIN_NAME_TOO_LONG", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_LEADING_HYPHEN", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_TRAILING_HYPHEN", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_HYPHEN_3_4", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_LEADING_COMBINING_MARK", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_DISALLOWED", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_PUNYCODE", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_LABEL_HAS_DOT", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_INVALID_ACE_LABEL", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_BIDI", "intl"),
    #[cfg(feature = "ext-intl")]
    ("IDNA_ERROR_CONTEXTJ", "intl"),
    ("JSON_HEX_TAG", "json"),
    ("JSON_HEX_AMP", "json"),
    ("JSON_HEX_APOS", "json"),
    ("JSON_HEX_QUOT", "json"),
    ("JSON_FORCE_OBJECT", "json"),
    ("JSON_NUMERIC_CHECK", "json"),
    ("JSON_UNESCAPED_SLASHES", "json"),
    ("JSON_PRETTY_PRINT", "json"),
    ("JSON_UNESCAPED_UNICODE", "json"),
    ("JSON_PARTIAL_OUTPUT_ON_ERROR", "json"),
    ("JSON_PRESERVE_ZERO_FRACTION", "json"),
    ("JSON_UNESCAPED_LINE_TERMINATORS", "json"),
    ("JSON_OBJECT_AS_ARRAY", "json"),
    ("JSON_BIGINT_AS_STRING", "json"),
    ("JSON_INVALID_UTF8_IGNORE", "json"),
    ("JSON_INVALID_UTF8_SUBSTITUTE", "json"),
    ("JSON_THROW_ON_ERROR", "json"),
    ("JSON_ERROR_NONE", "json"),
    ("JSON_ERROR_DEPTH", "json"),
    ("JSON_ERROR_STATE_MISMATCH", "json"),
    ("JSON_ERROR_CTRL_CHAR", "json"),
    ("JSON_ERROR_SYNTAX", "json"),
    ("JSON_ERROR_UTF8", "json"),
    ("JSON_ERROR_RECURSION", "json"),
    ("JSON_ERROR_INF_OR_NAN", "json"),
    ("JSON_ERROR_UNSUPPORTED_TYPE", "json"),
    ("JSON_ERROR_INVALID_PROPERTY_NAME", "json"),
    ("JSON_ERROR_UTF16", "json"),
    ("JSON_ERROR_NON_BACKED_ENUM", "json"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_DEREF_NEVER", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_DEREF_SEARCHING", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_DEREF_FINDING", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_DEREF_ALWAYS", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_MODIFY_BATCH_ADD", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_MODIFY_BATCH_REMOVE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_MODIFY_BATCH_REMOVE_ALL", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_MODIFY_BATCH_REPLACE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_MODIFY_BATCH_ATTRIB", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_MODIFY_BATCH_MODTYPE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_MODIFY_BATCH_VALUES", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_DEREF", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_SIZELIMIT", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_TIMELIMIT", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_NETWORK_TIMEOUT", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_TIMEOUT", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_PROTOCOL_VERSION", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_ERROR_NUMBER", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_REFERRALS", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_RESTART", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_HOST_NAME", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_ERROR_STRING", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_MATCHED_DN", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_SERVER_CONTROLS", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_CLIENT_CONTROLS", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_DEBUG_LEVEL", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_DIAGNOSTIC_MESSAGE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_SASL_MECH", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_SASL_REALM", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_SASL_AUTHCID", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_SASL_AUTHZID", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_SASL_NOCANON", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_SASL_USERNAME", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_REQUIRE_CERT", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_NEVER", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_HARD", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_DEMAND", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_ALLOW", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_TRY", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_CACERTDIR", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_CACERTFILE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_CERTFILE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_CIPHER_SUITE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_KEYFILE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_RANDOM_FILE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_CRLCHECK", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_CRL_NONE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_CRL_PEER", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_CRL_ALL", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_DHFILE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_CRLFILE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_PROTOCOL_MIN", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_PROTOCOL_SSL2", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_PROTOCOL_SSL3", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_PROTOCOL_TLS1_0", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_PROTOCOL_TLS1_1", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_PROTOCOL_TLS1_2", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_PROTOCOL_TLS1_3", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_PROTOCOL_MAX", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_TLS_PACKAGE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_KEEPALIVE_IDLE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_KEEPALIVE_PROBES", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_OPT_X_KEEPALIVE_INTERVAL", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_ESCAPE_FILTER", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_ESCAPE_DN", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_EXOP_START_TLS", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_EXOP_MODIFY_PASSWD", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_EXOP_REFRESH", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_EXOP_WHO_AM_I", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_EXOP_TURN", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_MANAGEDSAIT", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_PROXY_AUTHZ", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_SUBENTRIES", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_VALUESRETURNFILTER", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_ASSERT", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_PRE_READ", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_POST_READ", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_SORTREQUEST", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_SORTRESPONSE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_PAGEDRESULTS", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_AUTHZID_REQUEST", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_AUTHZID_RESPONSE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_SYNC", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_SYNC_STATE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_SYNC_DONE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_DONTUSECOPY", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_PASSWORDPOLICYREQUEST", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_PASSWORDPOLICYRESPONSE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_X_INCREMENTAL_VALUES", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_X_DOMAIN_SCOPE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_X_PERMISSIVE_MODIFY", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_X_SEARCH_OPTIONS", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_X_TREE_DELETE", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_X_EXTENDED_DN", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_VLVREQUEST", "ldap"),
    #[cfg(feature = "ext-ldap")]
    ("LDAP_CONTROL_VLVRESPONSE", "ldap"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_VERSION", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_DOTTED_VERSION", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_LOADED_VERSION", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_RECOVER", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NOENT", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NO_XXE", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_DTDLOAD", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_DTDATTR", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_DTDVALID", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NOERROR", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NOWARNING", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NOBLANKS", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_XINCLUDE", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NSCLEAN", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NOCDATA", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NONET", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_PEDANTIC", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_COMPACT", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NOXMLDECL", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_PARSEHUGE", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_BIGLINES", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_NOEMPTYTAG", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_SCHEMA_CREATE", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_HTML_NOIMPLIED", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_HTML_NODEFDTD", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_ERR_NONE", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_ERR_WARNING", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_ERR_ERROR", "libxml"),
    #[cfg(feature = "ext-libxml")]
    ("LIBXML_ERR_FATAL", "libxml"),
    #[cfg(feature = "ext-mbstring")]
    ("MB_ONIGURUMA_VERSION", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("MB_CASE_UPPER", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("MB_CASE_LOWER", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("MB_CASE_TITLE", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("MB_CASE_FOLD", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("MB_CASE_UPPER_SIMPLE", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("MB_CASE_LOWER_SIMPLE", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("MB_CASE_TITLE_SIMPLE", "mbstring"),
    #[cfg(feature = "ext-mbstring")]
    ("MB_CASE_FOLD_SIMPLE", "mbstring"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_READ_DEFAULT_GROUP", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_READ_DEFAULT_FILE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_OPT_CONNECT_TIMEOUT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_OPT_LOCAL_INFILE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_OPT_LOAD_DATA_LOCAL_DIR", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_INIT_COMMAND", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_OPT_READ_TIMEOUT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_OPT_NET_CMD_BUFFER_SIZE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_OPT_NET_READ_BUFFER_SIZE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_OPT_INT_AND_FLOAT_NATIVE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_OPT_SSL_VERIFY_SERVER_CERT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_SERVER_PUBLIC_KEY", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CLIENT_SSL", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CLIENT_COMPRESS", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CLIENT_INTERACTIVE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CLIENT_IGNORE_SPACE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CLIENT_NO_SCHEMA", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CLIENT_FOUND_ROWS", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CLIENT_SSL_VERIFY_SERVER_CERT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CLIENT_SSL_DONT_VERIFY_SERVER_CERT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CLIENT_CAN_HANDLE_EXPIRED_PASSWORDS", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_OPT_CAN_HANDLE_EXPIRED_PASSWORDS", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_STORE_RESULT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_USE_RESULT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_ASYNC", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_STORE_RESULT_COPY_DATA", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_ASSOC", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_NUM", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_BOTH", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_STMT_ATTR_UPDATE_MAX_LENGTH", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_STMT_ATTR_CURSOR_TYPE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CURSOR_TYPE_NO_CURSOR", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_CURSOR_TYPE_READ_ONLY", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_NOT_NULL_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_PRI_KEY_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_UNIQUE_KEY_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_MULTIPLE_KEY_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_BLOB_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_UNSIGNED_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_ZEROFILL_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_AUTO_INCREMENT_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TIMESTAMP_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_SET_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_NUM_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_PART_KEY_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_GROUP_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_ENUM_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_BINARY_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_NO_DEFAULT_VALUE_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_ON_UPDATE_NOW_FLAG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_DECIMAL", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_TINY", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_SHORT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_LONG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_FLOAT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_DOUBLE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_NULL", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_TIMESTAMP", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_LONGLONG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_INT24", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_DATE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_TIME", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_DATETIME", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_YEAR", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_NEWDATE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_ENUM", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_SET", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_TINY_BLOB", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_MEDIUM_BLOB", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_LONG_BLOB", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_BLOB", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_VAR_STRING", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_STRING", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_CHAR", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_GEOMETRY", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_VECTOR", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_JSON", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_NEWDECIMAL", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TYPE_BIT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_SET_CHARSET_NAME", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_NO_DATA", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_DATA_TRUNCATED", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REPORT_INDEX", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REPORT_ERROR", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REPORT_STRICT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REPORT_ALL", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REPORT_OFF", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_DEBUG_TRACE_ENABLED", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_SERVER_QUERY_NO_GOOD_INDEX_USED", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_SERVER_QUERY_NO_INDEX_USED", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_SERVER_QUERY_WAS_SLOW", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_SERVER_PS_OUT_PARAMS", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_GRANT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_LOG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_TABLES", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_HOSTS", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_STATUS", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_THREADS", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_REPLICA", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_SLAVE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_MASTER", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_REFRESH_BACKUP_LOG", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TRANS_START_WITH_CONSISTENT_SNAPSHOT", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TRANS_START_READ_WRITE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TRANS_START_READ_ONLY", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TRANS_COR_AND_CHAIN", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TRANS_COR_AND_NO_CHAIN", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TRANS_COR_RELEASE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_TRANS_COR_NO_RELEASE", "mysqli"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_IS_MARIADB", "mysqli"),
    #[cfg(feature = "ext-odbc")]
    ("ODBC_TYPE", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("ODBC_BINMODE_PASSTHRU", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("ODBC_BINMODE_RETURN", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("ODBC_BINMODE_CONVERT", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_ODBC_CURSORS", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CUR_USE_DRIVER", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CUR_USE_IF_NEEDED", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CUR_USE_ODBC", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CONCURRENCY", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CONCUR_READ_ONLY", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CONCUR_LOCK", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CONCUR_ROWVER", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CONCUR_VALUES", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CURSOR_TYPE", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CURSOR_FORWARD_ONLY", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CURSOR_KEYSET_DRIVEN", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CURSOR_DYNAMIC", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CURSOR_STATIC", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_KEYSET_SIZE", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_FETCH_FIRST", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_FETCH_NEXT", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_CHAR", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_VARCHAR", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_LONGVARCHAR", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_DECIMAL", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_NUMERIC", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_BIT", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_TINYINT", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_SMALLINT", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_INTEGER", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_BIGINT", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_REAL", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_FLOAT", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_DOUBLE", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_BINARY", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_VARBINARY", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_LONGVARBINARY", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_DATE", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_TIME", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_TIMESTAMP", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_TYPE_DATE", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_TYPE_TIME", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_TYPE_TIMESTAMP", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_WCHAR", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_WVARCHAR", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_WLONGVARCHAR", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_BEST_ROWID", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_ROWVER", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_SCOPE_CURROW", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_SCOPE_TRANSACTION", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_SCOPE_SESSION", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_NO_NULLS", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_NULLABLE", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_INDEX_UNIQUE", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_INDEX_ALL", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_ENSURE", "odbc"),
    #[cfg(feature = "ext-odbc")]
    ("SQL_QUICK", "odbc"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_VERSION_TEXT", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_VERSION_NUMBER", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("X509_PURPOSE_SSL_CLIENT", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("X509_PURPOSE_SSL_SERVER", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("X509_PURPOSE_NS_SSL_SERVER", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("X509_PURPOSE_SMIME_SIGN", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("X509_PURPOSE_SMIME_ENCRYPT", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("X509_PURPOSE_CRL_SIGN", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("X509_PURPOSE_ANY", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("X509_PURPOSE_OCSP_HELPER", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("X509_PURPOSE_TIMESTAMP_SIGN", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ALGO_SHA1", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ALGO_MD5", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ALGO_MD4", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ALGO_MD2", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ALGO_SHA224", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ALGO_SHA256", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ALGO_SHA384", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ALGO_SHA512", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ALGO_RMD160", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_DETACHED", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_TEXT", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NOINTERN", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NOVERIFY", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NOCHAIN", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NOCERTS", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NOATTR", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_BINARY", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NOSIGS", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NOOLDMIMETYPE", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NOSMIMECAP", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_CRLFEOL", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NOCRL", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("PKCS7_NO_DUAL_CONTENT", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CMS_DETACHED", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CMS_TEXT", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CMS_NOINTERN", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CMS_NOVERIFY", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CMS_NOCERTS", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CMS_NOATTR", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CMS_BINARY", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CMS_NOSIGS", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CMS_OLDMIMETYPE", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_PKCS1_PADDING", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_SSLV23_PADDING", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_NO_PADDING", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_PKCS1_OAEP_PADDING", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_PKCS1_PSS_PADDING", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_DEFAULT_STREAM_CIPHERS", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CIPHER_RC2_40", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CIPHER_RC2_128", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CIPHER_RC2_64", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CIPHER_DES", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CIPHER_3DES", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CIPHER_AES_128_CBC", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CIPHER_AES_192_CBC", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_CIPHER_AES_256_CBC", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_KEYTYPE_RSA", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_KEYTYPE_DSA", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_KEYTYPE_DH", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_KEYTYPE_EC", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_KEYTYPE_X25519", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_KEYTYPE_ED25519", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_KEYTYPE_X448", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_KEYTYPE_ED448", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_RAW_DATA", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ZERO_PADDING", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_DONT_ZERO_PAD_KEY", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_TLSEXT_SERVER_NAME", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ENCODING_DER", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ENCODING_SMIME", "openssl"),
    #[cfg(feature = "ext-openssl")]
    ("OPENSSL_ENCODING_PEM", "openssl"),
    ("WNOHANG", "pcntl"),
    ("WUNTRACED", "pcntl"),
    ("WCONTINUED", "pcntl"),
    ("WEXITED", "pcntl"),
    ("WSTOPPED", "pcntl"),
    ("WNOWAIT", "pcntl"),
    ("P_ALL", "pcntl"),
    ("P_PID", "pcntl"),
    ("P_PGID", "pcntl"),
    ("P_PIDFD", "pcntl"),
    ("P_UID", "pcntl"),
    ("P_GID", "pcntl"),
    ("P_SID", "pcntl"),
    ("P_JAILID", "pcntl"),
    ("SIG_IGN", "pcntl"),
    ("SIG_DFL", "pcntl"),
    ("SIG_ERR", "pcntl"),
    ("SIGHUP", "pcntl"),
    ("SIGINT", "pcntl"),
    ("SIGQUIT", "pcntl"),
    ("SIGILL", "pcntl"),
    ("SIGTRAP", "pcntl"),
    ("SIGABRT", "pcntl"),
    ("SIGIOT", "pcntl"),
    ("SIGBUS", "pcntl"),
    ("SIGFPE", "pcntl"),
    ("SIGKILL", "pcntl"),
    ("SIGUSR1", "pcntl"),
    ("SIGSEGV", "pcntl"),
    ("SIGUSR2", "pcntl"),
    ("SIGPIPE", "pcntl"),
    ("SIGALRM", "pcntl"),
    ("SIGTERM", "pcntl"),
    ("SIGSTKFLT", "pcntl"),
    ("SIGCLD", "pcntl"),
    ("SIGCHLD", "pcntl"),
    ("SIGCONT", "pcntl"),
    ("SIGSTOP", "pcntl"),
    ("SIGTSTP", "pcntl"),
    ("SIGTTIN", "pcntl"),
    ("SIGTTOU", "pcntl"),
    ("SIGURG", "pcntl"),
    ("SIGXCPU", "pcntl"),
    ("SIGXFSZ", "pcntl"),
    ("SIGVTALRM", "pcntl"),
    ("SIGPROF", "pcntl"),
    ("SIGWINCH", "pcntl"),
    ("SIGPOLL", "pcntl"),
    ("SIGIO", "pcntl"),
    ("SIGPWR", "pcntl"),
    ("SIGINFO", "pcntl"),
    ("SIGSYS", "pcntl"),
    ("SIGBABY", "pcntl"),
    ("SIGCKPT", "pcntl"),
    ("SIGCKPTEXIT", "pcntl"),
    ("SIGRTMIN", "pcntl"),
    ("SIGRTMAX", "pcntl"),
    ("PRIO_PGRP", "pcntl"),
    ("PRIO_USER", "pcntl"),
    ("PRIO_PROCESS", "pcntl"),
    ("PRIO_DARWIN_BG", "pcntl"),
    ("PRIO_DARWIN_THREAD", "pcntl"),
    ("SIG_BLOCK", "pcntl"),
    ("SIG_UNBLOCK", "pcntl"),
    ("SIG_SETMASK", "pcntl"),
    ("SI_USER", "pcntl"),
    ("SI_NOINFO", "pcntl"),
    ("SI_KERNEL", "pcntl"),
    ("SI_QUEUE", "pcntl"),
    ("SI_TIMER", "pcntl"),
    ("SI_MESGQ", "pcntl"),
    ("SI_ASYNCIO", "pcntl"),
    ("SI_SIGIO", "pcntl"),
    ("SI_TKILL", "pcntl"),
    ("CLD_EXITED", "pcntl"),
    ("CLD_KILLED", "pcntl"),
    ("CLD_DUMPED", "pcntl"),
    ("CLD_TRAPPED", "pcntl"),
    ("CLD_STOPPED", "pcntl"),
    ("CLD_CONTINUED", "pcntl"),
    ("TRAP_BRKPT", "pcntl"),
    ("TRAP_TRACE", "pcntl"),
    ("POLL_IN", "pcntl"),
    ("POLL_OUT", "pcntl"),
    ("POLL_MSG", "pcntl"),
    ("POLL_ERR", "pcntl"),
    ("POLL_PRI", "pcntl"),
    ("POLL_HUP", "pcntl"),
    ("ILL_ILLOPC", "pcntl"),
    ("ILL_ILLOPN", "pcntl"),
    ("ILL_ILLADR", "pcntl"),
    ("ILL_ILLTRP", "pcntl"),
    ("ILL_PRVOPC", "pcntl"),
    ("ILL_PRVREG", "pcntl"),
    ("ILL_COPROC", "pcntl"),
    ("ILL_BADSTK", "pcntl"),
    ("FPE_INTDIV", "pcntl"),
    ("FPE_INTOVF", "pcntl"),
    ("FPE_FLTDIV", "pcntl"),
    ("FPE_FLTOVF", "pcntl"),
    ("FPE_FLTUND", "pcntl"),
    ("FPE_FLTRES", "pcntl"),
    ("FPE_FLTINV", "pcntl"),
    ("FPE_FLTSUB", "pcntl"),
    ("SEGV_MAPERR", "pcntl"),
    ("SEGV_ACCERR", "pcntl"),
    ("BUS_ADRALN", "pcntl"),
    ("BUS_ADRERR", "pcntl"),
    ("BUS_OBJERR", "pcntl"),
    ("CLONE_NEWNS", "pcntl"),
    ("CLONE_NEWIPC", "pcntl"),
    ("CLONE_NEWUTS", "pcntl"),
    ("CLONE_NEWNET", "pcntl"),
    ("CLONE_NEWPID", "pcntl"),
    ("CLONE_NEWUSER", "pcntl"),
    ("CLONE_NEWCGROUP", "pcntl"),
    ("RFPROC", "pcntl"),
    ("RFNOWAIT", "pcntl"),
    ("RFCFDG", "pcntl"),
    ("RFFDG", "pcntl"),
    ("RFLINUXTHPN", "pcntl"),
    ("RFTSIGZMB", "pcntl"),
    ("RFTHREAD", "pcntl"),
    ("FORK_NOSIGCHLD", "pcntl"),
    ("FORK_WAITPID", "pcntl"),
    ("PCNTL_EINTR", "pcntl"),
    ("PCNTL_ECHILD", "pcntl"),
    ("PCNTL_EINVAL", "pcntl"),
    ("PCNTL_EAGAIN", "pcntl"),
    ("PCNTL_ESRCH", "pcntl"),
    ("PCNTL_EACCES", "pcntl"),
    ("PCNTL_EPERM", "pcntl"),
    ("PCNTL_ENOMEM", "pcntl"),
    ("PCNTL_E2BIG", "pcntl"),
    ("PCNTL_EFAULT", "pcntl"),
    ("PCNTL_EIO", "pcntl"),
    ("PCNTL_EISDIR", "pcntl"),
    ("PCNTL_ELIBBAD", "pcntl"),
    ("PCNTL_ELOOP", "pcntl"),
    ("PCNTL_EMFILE", "pcntl"),
    ("PCNTL_ENAMETOOLONG", "pcntl"),
    ("PCNTL_ENFILE", "pcntl"),
    ("PCNTL_ENOENT", "pcntl"),
    ("PCNTL_ENOEXEC", "pcntl"),
    ("PCNTL_ENOTDIR", "pcntl"),
    ("PCNTL_ETXTBSY", "pcntl"),
    ("PCNTL_ENOSPC", "pcntl"),
    ("PCNTL_EUSERS", "pcntl"),
    ("PCNTL_ECAPMODE", "pcntl"),
    ("PREG_PATTERN_ORDER", "pcre"),
    ("PREG_SET_ORDER", "pcre"),
    ("PREG_OFFSET_CAPTURE", "pcre"),
    ("PREG_UNMATCHED_AS_NULL", "pcre"),
    ("PREG_SPLIT_NO_EMPTY", "pcre"),
    ("PREG_SPLIT_DELIM_CAPTURE", "pcre"),
    ("PREG_SPLIT_OFFSET_CAPTURE", "pcre"),
    ("PREG_GREP_INVERT", "pcre"),
    ("PREG_NO_ERROR", "pcre"),
    ("PREG_INTERNAL_ERROR", "pcre"),
    ("PREG_BACKTRACK_LIMIT_ERROR", "pcre"),
    ("PREG_RECURSION_LIMIT_ERROR", "pcre"),
    ("PREG_BAD_UTF8_ERROR", "pcre"),
    ("PREG_BAD_UTF8_OFFSET_ERROR", "pcre"),
    ("PREG_JIT_STACKLIMIT_ERROR", "pcre"),
    ("PCRE_VERSION", "pcre"),
    ("PCRE_VERSION_MAJOR", "pcre"),
    ("PCRE_VERSION_MINOR", "pcre"),
    ("PCRE_JIT_SUPPORT", "pcre"),
    #[cfg(feature = "ext-pdo-odbc")]
    ("PDO_ODBC_TYPE", "PDO_ODBC"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_LIBPQ_VERSION", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_LIBPQ_VERSION_STR", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECT_FORCE_NEW", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECT_ASYNC", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_ASSOC", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_NUM", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_BOTH", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_NOTICE_LAST", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_NOTICE_ALL", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_NOTICE_CLEAR", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECTION_BAD", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECTION_OK", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECTION_STARTED", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECTION_MADE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECTION_AWAITING_RESPONSE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECTION_AUTH_OK", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECTION_SSL_STARTUP", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONNECTION_SETENV", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_POLLING_FAILED", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_POLLING_READING", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_POLLING_WRITING", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_POLLING_OK", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_POLLING_ACTIVE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_TRANSACTION_IDLE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_TRANSACTION_ACTIVE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_TRANSACTION_INTRANS", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_TRANSACTION_INERROR", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_TRANSACTION_UNKNOWN", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_ERRORS_TERSE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_ERRORS_DEFAULT", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_ERRORS_VERBOSE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_ERRORS_SQLSTATE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_SEEK_SET", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_SEEK_CUR", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_SEEK_END", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_STATUS_LONG", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_STATUS_STRING", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_EMPTY_QUERY", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_COMMAND_OK", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_TUPLES_OK", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_TUPLES_CHUNK", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_COPY_OUT", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_COPY_IN", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_BAD_RESPONSE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_NONFATAL_ERROR", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_FATAL_ERROR", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_SEVERITY", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_SQLSTATE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_MESSAGE_PRIMARY", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_MESSAGE_DETAIL", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_MESSAGE_HINT", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_STATEMENT_POSITION", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_INTERNAL_POSITION", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_INTERNAL_QUERY", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_CONTEXT", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_SOURCE_FILE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_SOURCE_LINE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_SOURCE_FUNCTION", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_SCHEMA_NAME", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_TABLE_NAME", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_COLUMN_NAME", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_DATATYPE_NAME", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_CONSTRAINT_NAME", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DIAG_SEVERITY_NONLOCALIZED", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONV_IGNORE_DEFAULT", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONV_FORCE_NULL", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_CONV_IGNORE_NOT_NULL", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DML_ESCAPE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DML_NO_CONV", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DML_EXEC", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DML_ASYNC", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_DML_STRING", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_TRACE_SUPPRESS_TIMESTAMPS", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_TRACE_REGRESS_MODE", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_SHOW_CONTEXT_NEVER", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_SHOW_CONTEXT_ERRORS", "pgsql"),
    #[cfg(feature = "ext-pgsql")]
    ("PGSQL_SHOW_CONTEXT_ALWAYS", "pgsql"),
    ("POSIX_F_OK", "posix"),
    ("POSIX_X_OK", "posix"),
    ("POSIX_W_OK", "posix"),
    ("POSIX_R_OK", "posix"),
    ("POSIX_S_IFREG", "posix"),
    ("POSIX_S_IFCHR", "posix"),
    ("POSIX_S_IFBLK", "posix"),
    ("POSIX_S_IFIFO", "posix"),
    ("POSIX_S_IFSOCK", "posix"),
    ("POSIX_RLIMIT_AS", "posix"),
    ("POSIX_RLIMIT_CORE", "posix"),
    ("POSIX_RLIMIT_CPU", "posix"),
    ("POSIX_RLIMIT_DATA", "posix"),
    ("POSIX_RLIMIT_FSIZE", "posix"),
    ("POSIX_RLIMIT_LOCKS", "posix"),
    ("POSIX_RLIMIT_MEMLOCK", "posix"),
    ("POSIX_RLIMIT_MSGQUEUE", "posix"),
    ("POSIX_RLIMIT_NICE", "posix"),
    ("POSIX_RLIMIT_NOFILE", "posix"),
    ("POSIX_RLIMIT_NPROC", "posix"),
    ("POSIX_RLIMIT_RSS", "posix"),
    ("POSIX_RLIMIT_RTPRIO", "posix"),
    ("POSIX_RLIMIT_RTTIME", "posix"),
    ("POSIX_RLIMIT_SIGPENDING", "posix"),
    ("POSIX_RLIMIT_STACK", "posix"),
    ("POSIX_RLIMIT_KQUEUES", "posix"),
    ("POSIX_RLIMIT_NPTS", "posix"),
    ("POSIX_RLIMIT_INFINITY", "posix"),
    ("POSIX_SC_ARG_MAX", "posix"),
    ("POSIX_SC_CHILD_MAX", "posix"),
    ("POSIX_SC_CLK_TCK", "posix"),
    ("POSIX_SC_PAGESIZE", "posix"),
    ("POSIX_SC_NPROCESSORS_CONF", "posix"),
    ("POSIX_SC_NPROCESSORS_ONLN", "posix"),
    ("POSIX_PC_LINK_MAX", "posix"),
    ("POSIX_PC_MAX_CANON", "posix"),
    ("POSIX_PC_MAX_INPUT", "posix"),
    ("POSIX_PC_NAME_MAX", "posix"),
    ("POSIX_PC_PATH_MAX", "posix"),
    ("POSIX_PC_PIPE_BUF", "posix"),
    ("POSIX_PC_CHOWN_RESTRICTED", "posix"),
    ("POSIX_PC_NO_TRUNC", "posix"),
    ("POSIX_PC_ALLOC_SIZE_MIN", "posix"),
    ("POSIX_PC_SYMLINK_MAX", "posix"),
    ("POSIX_SC_OPEN_MAX", "posix"),
    ("MT_RAND_MT19937", "random"),
    ("MT_RAND_PHP", "random"),
    #[cfg(feature = "ext-readline")]
    ("READLINE_LIB", "readline"),
    ("PHP_SESSION_DISABLED", "session"),
    ("PHP_SESSION_NONE", "session"),
    ("PHP_SESSION_ACTIVE", "session"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_OID_OUTPUT_SUFFIX", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_OID_OUTPUT_MODULE", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_OID_OUTPUT_FULL", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_OID_OUTPUT_NUMERIC", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_OID_OUTPUT_UCD", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_OID_OUTPUT_NONE", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_VALUE_LIBRARY", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_VALUE_PLAIN", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_VALUE_OBJECT", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_BIT_STR", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_OCTET_STR", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_OPAQUE", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_NULL", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_OBJECT_ID", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_IPADDRESS", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_COUNTER", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_UNSIGNED", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_TIMETICKS", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_UINTEGER", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_INTEGER", "snmp"),
    #[cfg(feature = "ext-snmp")]
    ("SNMP_COUNTER64", "snmp"),
    #[cfg(feature = "ext-soap")]
    ("APACHE_MAP", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_1_1", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_1_2", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_ACTOR_NEXT", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_ACTOR_NONE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_ACTOR_UNLIMATERECEIVER", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_AUTHENTICATION_BASIC", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_AUTHENTICATION_DIGEST", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_COMPRESSION_ACCEPT", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_COMPRESSION_DEFLATE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_COMPRESSION_GZIP", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_DOCUMENT", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_ENCODED", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_ENC_ARRAY", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_ENC_OBJECT", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_FUNCTIONS_ALL", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_LITERAL", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_PERSISTENCE_REQUEST", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_PERSISTENCE_SESSION", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_RPC", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_SINGLE_ELEMENT_ARRAYS", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_SSL_METHOD_SSLv2", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_SSL_METHOD_SSLv23", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_SSL_METHOD_SSLv3", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_SSL_METHOD_TLS", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_USE_XSI_ARRAY_TYPE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("SOAP_WAIT_ONE_WAY_CALLS", "soap"),
    #[cfg(feature = "ext-soap")]
    ("UNKNOWN_TYPE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("WSDL_CACHE_BOTH", "soap"),
    #[cfg(feature = "ext-soap")]
    ("WSDL_CACHE_DISK", "soap"),
    #[cfg(feature = "ext-soap")]
    ("WSDL_CACHE_MEMORY", "soap"),
    #[cfg(feature = "ext-soap")]
    ("WSDL_CACHE_NONE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_1999_NAMESPACE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_1999_TIMEINSTANT", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_ANYTYPE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_ANYURI", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_ANYXML", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_BASE64BINARY", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_BOOLEAN", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_BYTE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_DATE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_DATETIME", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_DECIMAL", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_DOUBLE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_DURATION", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_ENTITIES", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_ENTITY", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_FLOAT", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_GDAY", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_GMONTH", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_GMONTHDAY", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_GYEAR", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_GYEARMONTH", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_HEXBINARY", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_ID", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_IDREF", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_IDREFS", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_INT", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_INTEGER", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_LANGUAGE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_LONG", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NAME", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NAMESPACE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NCNAME", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NEGATIVEINTEGER", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NMTOKEN", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NMTOKENS", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NONNEGATIVEINTEGER", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NONPOSITIVEINTEGER", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NORMALIZEDSTRING", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_NOTATION", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_POSITIVEINTEGER", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_QNAME", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_SHORT", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_STRING", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_TIME", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_TOKEN", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_UNSIGNEDBYTE", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_UNSIGNEDINT", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_UNSIGNEDLONG", "soap"),
    #[cfg(feature = "ext-soap")]
    ("XSD_UNSIGNEDSHORT", "soap"),
    ("AF_UNIX", "sockets"),
    ("AF_INET", "sockets"),
    ("AF_INET6", "sockets"),
    ("AF_DIVERT", "sockets"),
    ("AF_PACKET", "sockets"),
    ("SOCK_STREAM", "sockets"),
    ("SOCK_DGRAM", "sockets"),
    ("SOCK_RAW", "sockets"),
    ("SOCK_SEQPACKET", "sockets"),
    ("SOCK_RDM", "sockets"),
    ("SOCK_CONN_DGRAM", "sockets"),
    ("SOCK_DCCP", "sockets"),
    ("SOCK_CLOEXEC", "sockets"),
    ("SOCK_NONBLOCK", "sockets"),
    ("MSG_OOB", "sockets"),
    ("MSG_WAITALL", "sockets"),
    ("MSG_CTRUNC", "sockets"),
    ("MSG_TRUNC", "sockets"),
    ("MSG_PEEK", "sockets"),
    ("MSG_DONTROUTE", "sockets"),
    ("MSG_EOR", "sockets"),
    ("MSG_EOF", "sockets"),
    ("MSG_CONFIRM", "sockets"),
    ("MSG_ERRQUEUE", "sockets"),
    ("MSG_NOSIGNAL", "sockets"),
    ("MSG_DONTWAIT", "sockets"),
    ("MSG_MORE", "sockets"),
    ("MSG_WAITFORONE", "sockets"),
    ("MSG_CMSG_CLOEXEC", "sockets"),
    ("MSG_ZEROCOPY", "sockets"),
    ("SO_DEBUG", "sockets"),
    ("SO_REUSEADDR", "sockets"),
    ("SO_REUSEPORT", "sockets"),
    ("SO_REUSEPORT_LB", "sockets"),
    ("SO_KEEPALIVE", "sockets"),
    ("SO_DONTROUTE", "sockets"),
    ("SO_LINGER", "sockets"),
    ("SO_LINGER_SEC", "sockets"),
    ("SO_BROADCAST", "sockets"),
    ("SO_OOBINLINE", "sockets"),
    ("SO_SNDBUF", "sockets"),
    ("SO_RCVBUF", "sockets"),
    ("SO_SNDLOWAT", "sockets"),
    ("SO_RCVLOWAT", "sockets"),
    ("SO_SNDTIMEO", "sockets"),
    ("SO_RCVTIMEO", "sockets"),
    ("SO_TYPE", "sockets"),
    ("SO_FAMILY", "sockets"),
    ("SO_ERROR", "sockets"),
    ("SO_BINDTODEVICE", "sockets"),
    ("SO_BINDTOIFINDEX", "sockets"),
    ("SO_LABEL", "sockets"),
    ("SO_PEERLABEL", "sockets"),
    ("SO_LISTENQLIMIT", "sockets"),
    ("SO_LISTENQLEN", "sockets"),
    ("SO_USER_COOKIE", "sockets"),
    ("SO_SETFIB", "sockets"),
    ("SO_ACCEPTFILTER", "sockets"),
    ("SO_RERROR", "sockets"),
    ("SO_SPLICE", "sockets"),
    ("SO_ZEROIZE", "sockets"),
    ("SOL_FILTER", "sockets"),
    ("FIL_ATTACH", "sockets"),
    ("FIL_DETACH", "sockets"),
    ("SO_DONTTRUNC", "sockets"),
    ("SO_WANTMORE", "sockets"),
    ("SOL_SOCKET", "sockets"),
    ("SOMAXCONN", "sockets"),
    ("SO_MARK", "sockets"),
    ("SO_RTABLE", "sockets"),
    ("SO_INCOMING_CPU", "sockets"),
    ("SO_MEMINFO", "sockets"),
    ("SO_BPF_EXTENSIONS", "sockets"),
    ("SO_EXCLBIND", "sockets"),
    ("SO_BUSY_POLL", "sockets"),
    ("SKF_AD_OFF", "sockets"),
    ("SKF_AD_PROTOCOL", "sockets"),
    ("SKF_AD_PKTTYPE", "sockets"),
    ("SKF_AD_IFINDEX", "sockets"),
    ("SKF_AD_NLATTR", "sockets"),
    ("SKF_AD_NLATTR_NEST", "sockets"),
    ("SKF_AD_MARK", "sockets"),
    ("SKF_AD_QUEUE", "sockets"),
    ("SKF_AD_HATYPE", "sockets"),
    ("SKF_AD_RXHASH", "sockets"),
    ("SKF_AD_CPU", "sockets"),
    ("SKF_AD_ALU_XOR_X", "sockets"),
    ("SKF_AD_VLAN_TAG", "sockets"),
    ("SKF_AD_VLAN_TAG_PRESENT", "sockets"),
    ("SKF_AD_PAY_OFFSET", "sockets"),
    ("SKF_AD_RANDOM", "sockets"),
    ("SKF_AD_VLAN_TPID", "sockets"),
    ("SKF_AD_MAX", "sockets"),
    ("TCP_CONGESTION", "sockets"),
    ("TCP_SYNCNT", "sockets"),
    ("SO_ZEROCOPY", "sockets"),
    ("TCP_NODELAY", "sockets"),
    ("TCP_NOTSENT_LOWAT", "sockets"),
    ("TCP_DEFER_ACCEPT", "sockets"),
    ("TCP_KEEPALIVE", "sockets"),
    ("TCP_KEEPIDLE", "sockets"),
    ("TCP_KEEPINTVL", "sockets"),
    ("TCP_KEEPCNT", "sockets"),
    ("TCP_FUNCTION_BLK", "sockets"),
    ("TCP_FUNCTION_ALIAS", "sockets"),
    ("TCP_REUSPORT_LB_NUMA", "sockets"),
    ("TCP_REUSPORT_LB_NUMA_NODOM", "sockets"),
    ("TCP_REUSPORT_LB_NUMA_CURDOM", "sockets"),
    ("TCP_BBR_ALGORITHM", "sockets"),
    ("PHP_NORMAL_READ", "sockets"),
    ("PHP_BINARY_READ", "sockets"),
    ("MCAST_JOIN_GROUP", "sockets"),
    ("MCAST_LEAVE_GROUP", "sockets"),
    ("MCAST_BLOCK_SOURCE", "sockets"),
    ("MCAST_UNBLOCK_SOURCE", "sockets"),
    ("MCAST_JOIN_SOURCE_GROUP", "sockets"),
    ("MCAST_LEAVE_SOURCE_GROUP", "sockets"),
    ("IP_MULTICAST_IF", "sockets"),
    ("IP_MULTICAST_TTL", "sockets"),
    ("IP_MULTICAST_LOOP", "sockets"),
    ("IP_BIND_ADDRESS_NO_PORT", "sockets"),
    ("IPV6_MULTICAST_IF", "sockets"),
    ("IPV6_MULTICAST_HOPS", "sockets"),
    ("IPV6_MULTICAST_LOOP", "sockets"),
    ("IPV6_V6ONLY", "sockets"),
    ("IP_PORTRANGE", "sockets"),
    ("IP_PORTRANGE_DEFAULT", "sockets"),
    ("IP_PORTRANGE_HIGH", "sockets"),
    ("IP_PORTRANGE_LOW", "sockets"),
    ("SOCKET_EPERM", "sockets"),
    ("SOCKET_ENOENT", "sockets"),
    ("SOCKET_EINTR", "sockets"),
    ("SOCKET_EIO", "sockets"),
    ("SOCKET_ENXIO", "sockets"),
    ("SOCKET_E2BIG", "sockets"),
    ("SOCKET_EBADF", "sockets"),
    ("SOCKET_EAGAIN", "sockets"),
    ("SOCKET_ENOMEM", "sockets"),
    ("SOCKET_EACCES", "sockets"),
    ("SOCKET_EFAULT", "sockets"),
    ("SOCKET_ENOTBLK", "sockets"),
    ("SOCKET_EBUSY", "sockets"),
    ("SOCKET_EEXIST", "sockets"),
    ("SOCKET_EXDEV", "sockets"),
    ("SOCKET_ENODEV", "sockets"),
    ("SOCKET_ENOTDIR", "sockets"),
    ("SOCKET_EISDIR", "sockets"),
    ("SOCKET_EINVAL", "sockets"),
    ("SOCKET_ENFILE", "sockets"),
    ("SOCKET_EMFILE", "sockets"),
    ("SOCKET_ENOTTY", "sockets"),
    ("SOCKET_ENOSPC", "sockets"),
    ("SOCKET_ESPIPE", "sockets"),
    ("SOCKET_EROFS", "sockets"),
    ("SOCKET_EMLINK", "sockets"),
    ("SOCKET_EPIPE", "sockets"),
    ("SOCKET_ENAMETOOLONG", "sockets"),
    ("SOCKET_ENOLCK", "sockets"),
    ("SOCKET_ENOSYS", "sockets"),
    ("SOCKET_ENOTEMPTY", "sockets"),
    ("SOCKET_ELOOP", "sockets"),
    ("SOCKET_EWOULDBLOCK", "sockets"),
    ("SOCKET_ENOMSG", "sockets"),
    ("SOCKET_EIDRM", "sockets"),
    ("SOCKET_ECHRNG", "sockets"),
    ("SOCKET_EL2NSYNC", "sockets"),
    ("SOCKET_EL3HLT", "sockets"),
    ("SOCKET_EL3RST", "sockets"),
    ("SOCKET_ELNRNG", "sockets"),
    ("SOCKET_EUNATCH", "sockets"),
    ("SOCKET_ENOCSI", "sockets"),
    ("SOCKET_EL2HLT", "sockets"),
    ("SOCKET_EBADE", "sockets"),
    ("SOCKET_EBADR", "sockets"),
    ("SOCKET_EXFULL", "sockets"),
    ("SOCKET_ENOANO", "sockets"),
    ("SOCKET_EBADRQC", "sockets"),
    ("SOCKET_EBADSLT", "sockets"),
    ("SOCKET_ENOSTR", "sockets"),
    ("SOCKET_ENODATA", "sockets"),
    ("SOCKET_ETIME", "sockets"),
    ("SOCKET_ENOSR", "sockets"),
    ("SOCKET_ENONET", "sockets"),
    ("SOCKET_EREMOTE", "sockets"),
    ("SOCKET_ENOLINK", "sockets"),
    ("SOCKET_EADV", "sockets"),
    ("SOCKET_ESRMNT", "sockets"),
    ("SOCKET_ECOMM", "sockets"),
    ("SOCKET_EPROTO", "sockets"),
    ("SOCKET_EMULTIHOP", "sockets"),
    ("SOCKET_EBADMSG", "sockets"),
    ("SOCKET_ENOTUNIQ", "sockets"),
    ("SOCKET_EBADFD", "sockets"),
    ("SOCKET_EREMCHG", "sockets"),
    ("SOCKET_ERESTART", "sockets"),
    ("SOCKET_ESTRPIPE", "sockets"),
    ("SOCKET_EUSERS", "sockets"),
    ("SOCKET_ENOTSOCK", "sockets"),
    ("SOCKET_EDESTADDRREQ", "sockets"),
    ("SOCKET_EMSGSIZE", "sockets"),
    ("SOCKET_EPROTOTYPE", "sockets"),
    ("SOCKET_ENOPROTOOPT", "sockets"),
    ("SOCKET_EPROTONOSUPPORT", "sockets"),
    ("SOCKET_ESOCKTNOSUPPORT", "sockets"),
    ("SOCKET_EOPNOTSUPP", "sockets"),
    ("SOCKET_EPFNOSUPPORT", "sockets"),
    ("SOCKET_EAFNOSUPPORT", "sockets"),
    ("SOCKET_EADDRINUSE", "sockets"),
    ("SOCKET_EADDRNOTAVAIL", "sockets"),
    ("SOCKET_ENETDOWN", "sockets"),
    ("SOCKET_ENETUNREACH", "sockets"),
    ("SOCKET_ENETRESET", "sockets"),
    ("SOCKET_ECONNABORTED", "sockets"),
    ("SOCKET_ECONNRESET", "sockets"),
    ("SOCKET_ENOBUFS", "sockets"),
    ("SOCKET_EISCONN", "sockets"),
    ("SOCKET_ENOTCONN", "sockets"),
    ("SOCKET_ESHUTDOWN", "sockets"),
    ("SOCKET_ETOOMANYREFS", "sockets"),
    ("SOCKET_ETIMEDOUT", "sockets"),
    ("SOCKET_ECONNREFUSED", "sockets"),
    ("SOCKET_EHOSTDOWN", "sockets"),
    ("SOCKET_EHOSTUNREACH", "sockets"),
    ("SOCKET_EALREADY", "sockets"),
    ("SOCKET_EINPROGRESS", "sockets"),
    ("SOCKET_EISNAM", "sockets"),
    ("SOCKET_EREMOTEIO", "sockets"),
    ("SOCKET_EDQUOT", "sockets"),
    ("SOCKET_ENOMEDIUM", "sockets"),
    ("SOCKET_EMEDIUMTYPE", "sockets"),
    ("SOCKET_ESTALE", "sockets"),
    ("SOCKET_EDISCON", "sockets"),
    ("SOCKET_SYSNOTREADY", "sockets"),
    ("SOCKET_VERNOTSUPPORTED", "sockets"),
    ("SOCKET_NOTINITIALISED", "sockets"),
    ("SOCKET_HOST_NOT_FOUND", "sockets"),
    ("SOCKET_TRY_AGAIN", "sockets"),
    ("SOCKET_NO_RECOVERY", "sockets"),
    ("SOCKET_NO_DATA", "sockets"),
    ("SOCKET_NO_ADDRESS", "sockets"),
    ("IPPROTO_IP", "sockets"),
    ("IPPROTO_IPV6", "sockets"),
    ("SOL_TCP", "sockets"),
    ("SOL_UDP", "sockets"),
    ("SOL_UDPLITE", "sockets"),
    ("IPPROTO_ICMP", "sockets"),
    ("IPPROTO_ICMPV6", "sockets"),
    ("IPV6_UNICAST_HOPS", "sockets"),
    ("AI_PASSIVE", "sockets"),
    ("AI_CANONNAME", "sockets"),
    ("AI_NUMERICHOST", "sockets"),
    ("AI_V4MAPPED", "sockets"),
    ("AI_ALL", "sockets"),
    ("AI_ADDRCONFIG", "sockets"),
    ("AI_IDN", "sockets"),
    ("AI_CANONIDN", "sockets"),
    ("AI_NUMERICSERV", "sockets"),
    ("SOL_LOCAL", "sockets"),
    ("IPV6_RECVPKTINFO", "sockets"),
    ("IPV6_PKTINFO", "sockets"),
    ("IPV6_RECVHOPLIMIT", "sockets"),
    ("IPV6_HOPLIMIT", "sockets"),
    ("IPV6_RECVTCLASS", "sockets"),
    ("IPV6_TCLASS", "sockets"),
    ("SCM_RIGHTS", "sockets"),
    ("SCM_CREDENTIALS", "sockets"),
    ("SCM_CREDS", "sockets"),
    ("SO_PASSCRED", "sockets"),
    ("SCM_CREDS2", "sockets"),
    ("LOCAL_CREDS_PERSISTENT", "sockets"),
    ("LOCAL_CREDS", "sockets"),
    ("SO_ATTACH_REUSEPORT_CBPF", "sockets"),
    ("SO_DETACH_FILTER", "sockets"),
    ("SO_DETACH_BPF", "sockets"),
    ("SO_EXCLUSIVEADDRUSE", "sockets"),
    ("SO_NOSIGPIPE", "sockets"),
    ("TCP_QUICKACK", "sockets"),
    ("TCP_REPAIR", "sockets"),
    ("IP_BINDANY", "sockets"),
    ("IP_DONTFRAG", "sockets"),
    ("IP_MTU_DISCOVER", "sockets"),
    ("IP_PMTUDISC_DO", "sockets"),
    ("IP_PMTUDISC_DONT", "sockets"),
    ("IP_PMTUDISC_WANT", "sockets"),
    ("IP_PMTUDISC_PROBE", "sockets"),
    ("IP_PMTUDISC_INTERFACE", "sockets"),
    ("IP_PMTUDISC_OMIT", "sockets"),
    ("UDPLITE_SEND_CSCOV", "sockets"),
    ("UDPLITE_RECV_CSCOV", "sockets"),
    ("ETH_P_IP", "sockets"),
    ("ETH_P_IPV6", "sockets"),
    ("ETH_P_LOOP", "sockets"),
    ("ETH_P_ALL", "sockets"),
    ("UDP_SEGMENT", "sockets"),
    ("SHUT_RD", "sockets"),
    ("SHUT_WR", "sockets"),
    ("SHUT_RDWR", "sockets"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_LIBRARY_VERSION", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_LIBRARY_MAJOR_VERSION", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_LIBRARY_MINOR_VERSION", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AES256GCM_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AES256GCM_NSECBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AES256GCM_NPUBBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AES256GCM_ABYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AEGIS128L_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AEGIS128L_NSECBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AEGIS128L_NPUBBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AEGIS128L_ABYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AEGIS256_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AEGIS256_NSECBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AEGIS256_NPUBBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_AEGIS256_ABYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_NSECBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_NPUBBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_ABYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_IETF_KEYBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_IETF_NSECBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_IETF_NPUBBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_IETF_ABYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_AEAD_XCHACHA20POLY1305_IETF_KEYBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_AEAD_XCHACHA20POLY1305_IETF_NSECBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_AEAD_XCHACHA20POLY1305_IETF_NPUBBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AEAD_XCHACHA20POLY1305_IETF_ABYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AUTH_BYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_AUTH_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_BOX_SEALBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_BOX_SECRETKEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_BOX_PUBLICKEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_BOX_KEYPAIRBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_BOX_MACBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_BOX_NONCEBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_BOX_SEEDBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_KDF_BYTES_MIN", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_KDF_BYTES_MAX", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_KDF_CONTEXTBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_KDF_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_KX_SEEDBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_KX_SESSIONKEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_KX_PUBLICKEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_KX_SECRETKEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_KX_KEYPAIRBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_ABYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_HEADERBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_KEYBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_MESSAGEBYTES_MAX",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_TAG_MESSAGE",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_TAG_PUSH",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_TAG_REKEY",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_TAG_FINAL",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_GENERICHASH_BYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_GENERICHASH_BYTES_MIN", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_GENERICHASH_BYTES_MAX", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_GENERICHASH_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_GENERICHASH_KEYBYTES_MIN", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_GENERICHASH_KEYBYTES_MAX", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_ALG_ARGON2I13", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_ALG_ARGON2ID13", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_ALG_DEFAULT", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_SALTBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_STRPREFIX", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_OPSLIMIT_INTERACTIVE", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_MEMLIMIT_INTERACTIVE", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_OPSLIMIT_MODERATE", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_MEMLIMIT_MODERATE", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_OPSLIMIT_SENSITIVE", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_PWHASH_MEMLIMIT_SENSITIVE", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_PWHASH_SCRYPTSALSA208SHA256_SALTBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_PWHASH_SCRYPTSALSA208SHA256_STRPREFIX",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_PWHASH_SCRYPTSALSA208SHA256_OPSLIMIT_INTERACTIVE",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_PWHASH_SCRYPTSALSA208SHA256_MEMLIMIT_INTERACTIVE",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_PWHASH_SCRYPTSALSA208SHA256_OPSLIMIT_SENSITIVE",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_PWHASH_SCRYPTSALSA208SHA256_MEMLIMIT_SENSITIVE",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SCALARMULT_BYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SCALARMULT_SCALARBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SHORTHASH_BYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SHORTHASH_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SECRETBOX_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SECRETBOX_MACBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SECRETBOX_NONCEBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SIGN_BYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SIGN_SEEDBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SIGN_PUBLICKEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SIGN_SECRETKEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SIGN_KEYPAIRBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_STREAM_NONCEBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_STREAM_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_STREAM_XCHACHA20_NONCEBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_STREAM_XCHACHA20_KEYBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_BASE64_VARIANT_ORIGINAL", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_BASE64_VARIANT_ORIGINAL_NO_PADDING", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_BASE64_VARIANT_URLSAFE", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_BASE64_VARIANT_URLSAFE_NO_PADDING", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_SCALARMULT_RISTRETTO255_BYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_SCALARMULT_RISTRETTO255_SCALARBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_CORE_RISTRETTO255_BYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_CORE_RISTRETTO255_HASHBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES", "sodium"),
    #[cfg(feature = "ext-sodium")]
    (
        "SODIUM_CRYPTO_CORE_RISTRETTO255_NONREDUCEDSCALARBYTES",
        "sodium",
    ),
    #[cfg(feature = "ext-sodium")]
    ("PASSWORD_ARGON2I", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("PASSWORD_ARGON2ID", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("PASSWORD_ARGON2_DEFAULT_MEMORY_COST", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("PASSWORD_ARGON2_DEFAULT_TIME_COST", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("PASSWORD_ARGON2_DEFAULT_THREADS", "sodium"),
    #[cfg(feature = "ext-sodium")]
    ("PASSWORD_ARGON2_PROVIDER", "sodium"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_ASSOC", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_NUM", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_BOTH", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_INTEGER", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_FLOAT", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_TEXT", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_BLOB", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_NULL", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_OPEN_READONLY", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_OPEN_READWRITE", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_OPEN_CREATE", "sqlite3"),
    #[cfg(feature = "ext-sqlite3")]
    ("SQLITE3_DETERMINISTIC", "sqlite3"),
    ("EXTR_OVERWRITE", "standard"),
    ("EXTR_SKIP", "standard"),
    ("EXTR_PREFIX_SAME", "standard"),
    ("EXTR_PREFIX_ALL", "standard"),
    ("EXTR_PREFIX_INVALID", "standard"),
    ("EXTR_PREFIX_IF_EXISTS", "standard"),
    ("EXTR_IF_EXISTS", "standard"),
    ("EXTR_REFS", "standard"),
    ("SORT_ASC", "standard"),
    ("SORT_DESC", "standard"),
    ("SORT_REGULAR", "standard"),
    ("SORT_NUMERIC", "standard"),
    ("SORT_STRING", "standard"),
    ("SORT_LOCALE_STRING", "standard"),
    ("SORT_NATURAL", "standard"),
    ("SORT_FLAG_CASE", "standard"),
    ("CASE_LOWER", "standard"),
    ("CASE_UPPER", "standard"),
    ("COUNT_NORMAL", "standard"),
    ("COUNT_RECURSIVE", "standard"),
    ("ARRAY_FILTER_USE_BOTH", "standard"),
    ("ARRAY_FILTER_USE_KEY", "standard"),
    ("ASSERT_ACTIVE", "standard"),
    ("ASSERT_CALLBACK", "standard"),
    ("ASSERT_BAIL", "standard"),
    ("ASSERT_WARNING", "standard"),
    ("ASSERT_EXCEPTION", "standard"),
    ("CONNECTION_ABORTED", "standard"),
    ("CONNECTION_NORMAL", "standard"),
    ("CONNECTION_TIMEOUT", "standard"),
    ("INI_USER", "standard"),
    ("INI_PERDIR", "standard"),
    ("INI_SYSTEM", "standard"),
    ("INI_ALL", "standard"),
    ("INI_SCANNER_NORMAL", "standard"),
    ("INI_SCANNER_RAW", "standard"),
    ("INI_SCANNER_TYPED", "standard"),
    ("PHP_URL_SCHEME", "standard"),
    ("PHP_URL_HOST", "standard"),
    ("PHP_URL_PORT", "standard"),
    ("PHP_URL_USER", "standard"),
    ("PHP_URL_PASS", "standard"),
    ("PHP_URL_PATH", "standard"),
    ("PHP_URL_QUERY", "standard"),
    ("PHP_URL_FRAGMENT", "standard"),
    ("PHP_QUERY_RFC1738", "standard"),
    ("PHP_QUERY_RFC3986", "standard"),
    ("M_E", "standard"),
    ("M_LOG2E", "standard"),
    ("M_LOG10E", "standard"),
    ("M_LN2", "standard"),
    ("M_LN10", "standard"),
    ("M_PI", "standard"),
    ("M_PI_2", "standard"),
    ("M_PI_4", "standard"),
    ("M_1_PI", "standard"),
    ("M_2_PI", "standard"),
    ("M_SQRTPI", "standard"),
    ("M_2_SQRTPI", "standard"),
    ("M_LNPI", "standard"),
    ("M_EULER", "standard"),
    ("M_SQRT2", "standard"),
    ("M_SQRT1_2", "standard"),
    ("M_SQRT3", "standard"),
    ("INF", "standard"),
    ("NAN", "standard"),
    ("PHP_ROUND_HALF_UP", "standard"),
    ("PHP_ROUND_HALF_DOWN", "standard"),
    ("PHP_ROUND_HALF_EVEN", "standard"),
    ("PHP_ROUND_HALF_ODD", "standard"),
    ("CRYPT_SALT_LENGTH", "standard"),
    ("CRYPT_STD_DES", "standard"),
    ("CRYPT_EXT_DES", "standard"),
    ("CRYPT_MD5", "standard"),
    ("CRYPT_BLOWFISH", "standard"),
    ("CRYPT_SHA256", "standard"),
    ("CRYPT_SHA512", "standard"),
    ("DNS_A", "standard"),
    ("DNS_NS", "standard"),
    ("DNS_CNAME", "standard"),
    ("DNS_SOA", "standard"),
    ("DNS_PTR", "standard"),
    ("DNS_HINFO", "standard"),
    ("DNS_CAA", "standard"),
    ("DNS_MX", "standard"),
    ("DNS_TXT", "standard"),
    ("DNS_SRV", "standard"),
    ("DNS_NAPTR", "standard"),
    ("DNS_AAAA", "standard"),
    ("DNS_A6", "standard"),
    ("DNS_ANY", "standard"),
    ("DNS_ALL", "standard"),
    ("HTML_SPECIALCHARS", "standard"),
    ("HTML_ENTITIES", "standard"),
    ("ENT_COMPAT", "standard"),
    ("ENT_QUOTES", "standard"),
    ("ENT_NOQUOTES", "standard"),
    ("ENT_IGNORE", "standard"),
    ("ENT_SUBSTITUTE", "standard"),
    ("ENT_DISALLOWED", "standard"),
    ("ENT_HTML401", "standard"),
    ("ENT_XML1", "standard"),
    ("ENT_XHTML", "standard"),
    ("ENT_HTML5", "standard"),
    ("IMAGETYPE_GIF", "standard"),
    ("IMAGETYPE_JPEG", "standard"),
    ("IMAGETYPE_PNG", "standard"),
    ("IMAGETYPE_SWF", "standard"),
    ("IMAGETYPE_PSD", "standard"),
    ("IMAGETYPE_BMP", "standard"),
    ("IMAGETYPE_TIFF_II", "standard"),
    ("IMAGETYPE_TIFF_MM", "standard"),
    ("IMAGETYPE_JPC", "standard"),
    ("IMAGETYPE_JP2", "standard"),
    ("IMAGETYPE_JPX", "standard"),
    ("IMAGETYPE_JB2", "standard"),
    ("IMAGETYPE_SWC", "standard"),
    ("IMAGETYPE_IFF", "standard"),
    ("IMAGETYPE_WBMP", "standard"),
    ("IMAGETYPE_JPEG2000", "standard"),
    ("IMAGETYPE_XBM", "standard"),
    ("IMAGETYPE_ICO", "standard"),
    ("IMAGETYPE_WEBP", "standard"),
    ("IMAGETYPE_AVIF", "standard"),
    ("IMAGETYPE_HEIF", "standard"),
    ("IMAGETYPE_UNKNOWN", "standard"),
    ("IMAGETYPE_COUNT", "standard"),
    ("INFO_GENERAL", "standard"),
    ("INFO_CREDITS", "standard"),
    ("INFO_CONFIGURATION", "standard"),
    ("INFO_MODULES", "standard"),
    ("INFO_ENVIRONMENT", "standard"),
    ("INFO_VARIABLES", "standard"),
    ("INFO_LICENSE", "standard"),
    ("INFO_ALL", "standard"),
    ("CREDITS_GROUP", "standard"),
    ("CREDITS_GENERAL", "standard"),
    ("CREDITS_SAPI", "standard"),
    ("CREDITS_MODULES", "standard"),
    ("CREDITS_DOCS", "standard"),
    ("CREDITS_FULLPAGE", "standard"),
    ("CREDITS_QA", "standard"),
    ("CREDITS_ALL", "standard"),
    ("LOG_EMERG", "standard"),
    ("LOG_ALERT", "standard"),
    ("LOG_CRIT", "standard"),
    ("LOG_ERR", "standard"),
    ("LOG_WARNING", "standard"),
    ("LOG_NOTICE", "standard"),
    ("LOG_INFO", "standard"),
    ("LOG_DEBUG", "standard"),
    ("LOG_KERN", "standard"),
    ("LOG_USER", "standard"),
    ("LOG_MAIL", "standard"),
    ("LOG_DAEMON", "standard"),
    ("LOG_AUTH", "standard"),
    ("LOG_SYSLOG", "standard"),
    ("LOG_LPR", "standard"),
    ("LOG_NEWS", "standard"),
    ("LOG_UUCP", "standard"),
    ("LOG_CRON", "standard"),
    ("LOG_AUTHPRIV", "standard"),
    ("LOG_LOCAL0", "standard"),
    ("LOG_LOCAL1", "standard"),
    ("LOG_LOCAL2", "standard"),
    ("LOG_LOCAL3", "standard"),
    ("LOG_LOCAL4", "standard"),
    ("LOG_LOCAL5", "standard"),
    ("LOG_LOCAL6", "standard"),
    ("LOG_LOCAL7", "standard"),
    ("LOG_PID", "standard"),
    ("LOG_CONS", "standard"),
    ("LOG_ODELAY", "standard"),
    ("LOG_NDELAY", "standard"),
    ("LOG_NOWAIT", "standard"),
    ("LOG_PERROR", "standard"),
    ("STR_PAD_LEFT", "standard"),
    ("STR_PAD_RIGHT", "standard"),
    ("STR_PAD_BOTH", "standard"),
    ("PATHINFO_DIRNAME", "standard"),
    ("PATHINFO_BASENAME", "standard"),
    ("PATHINFO_EXTENSION", "standard"),
    ("PATHINFO_FILENAME", "standard"),
    ("PATHINFO_ALL", "standard"),
    ("CHAR_MAX", "standard"),
    ("LC_CTYPE", "standard"),
    ("LC_NUMERIC", "standard"),
    ("LC_TIME", "standard"),
    ("LC_COLLATE", "standard"),
    ("LC_MONETARY", "standard"),
    ("LC_ALL", "standard"),
    ("LC_MESSAGES", "standard"),
    ("ABDAY_1", "standard"),
    ("ABDAY_2", "standard"),
    ("ABDAY_3", "standard"),
    ("ABDAY_4", "standard"),
    ("ABDAY_5", "standard"),
    ("ABDAY_6", "standard"),
    ("ABDAY_7", "standard"),
    ("DAY_1", "standard"),
    ("DAY_2", "standard"),
    ("DAY_3", "standard"),
    ("DAY_4", "standard"),
    ("DAY_5", "standard"),
    ("DAY_6", "standard"),
    ("DAY_7", "standard"),
    ("ABMON_1", "standard"),
    ("ABMON_2", "standard"),
    ("ABMON_3", "standard"),
    ("ABMON_4", "standard"),
    ("ABMON_5", "standard"),
    ("ABMON_6", "standard"),
    ("ABMON_7", "standard"),
    ("ABMON_8", "standard"),
    ("ABMON_9", "standard"),
    ("ABMON_10", "standard"),
    ("ABMON_11", "standard"),
    ("ABMON_12", "standard"),
    ("MON_1", "standard"),
    ("MON_2", "standard"),
    ("MON_3", "standard"),
    ("MON_4", "standard"),
    ("MON_5", "standard"),
    ("MON_6", "standard"),
    ("MON_7", "standard"),
    ("MON_8", "standard"),
    ("MON_9", "standard"),
    ("MON_10", "standard"),
    ("MON_11", "standard"),
    ("MON_12", "standard"),
    ("AM_STR", "standard"),
    ("PM_STR", "standard"),
    ("D_T_FMT", "standard"),
    ("D_FMT", "standard"),
    ("T_FMT", "standard"),
    ("T_FMT_AMPM", "standard"),
    ("ERA", "standard"),
    ("ERA_YEAR", "standard"),
    ("ERA_D_T_FMT", "standard"),
    ("ERA_D_FMT", "standard"),
    ("ERA_T_FMT", "standard"),
    ("ALT_DIGITS", "standard"),
    ("INT_CURR_SYMBOL", "standard"),
    ("CURRENCY_SYMBOL", "standard"),
    ("CRNCYSTR", "standard"),
    ("MON_DECIMAL_POINT", "standard"),
    ("MON_THOUSANDS_SEP", "standard"),
    ("MON_GROUPING", "standard"),
    ("POSITIVE_SIGN", "standard"),
    ("NEGATIVE_SIGN", "standard"),
    ("INT_FRAC_DIGITS", "standard"),
    ("FRAC_DIGITS", "standard"),
    ("P_CS_PRECEDES", "standard"),
    ("P_SEP_BY_SPACE", "standard"),
    ("N_CS_PRECEDES", "standard"),
    ("N_SEP_BY_SPACE", "standard"),
    ("P_SIGN_POSN", "standard"),
    ("N_SIGN_POSN", "standard"),
    ("DECIMAL_POINT", "standard"),
    ("RADIXCHAR", "standard"),
    ("THOUSANDS_SEP", "standard"),
    ("THOUSEP", "standard"),
    ("GROUPING", "standard"),
    ("YESEXPR", "standard"),
    ("NOEXPR", "standard"),
    ("YESSTR", "standard"),
    ("NOSTR", "standard"),
    ("CODESET", "standard"),
    ("IMAGETYPE_SVG", "standard"),
    ("DIRECTORY_SEPARATOR", "standard"),
    ("PATH_SEPARATOR", "standard"),
    ("GLOB_BRACE", "standard"),
    ("GLOB_ERR", "standard"),
    ("GLOB_MARK", "standard"),
    ("GLOB_NOCHECK", "standard"),
    ("GLOB_NOESCAPE", "standard"),
    ("GLOB_NOSORT", "standard"),
    ("GLOB_ONLYDIR", "standard"),
    ("GLOB_AVAILABLE_FLAGS", "standard"),
    ("SCANDIR_SORT_ASCENDING", "standard"),
    ("SCANDIR_SORT_DESCENDING", "standard"),
    ("SCANDIR_SORT_NONE", "standard"),
    ("SEEK_SET", "standard"),
    ("SEEK_CUR", "standard"),
    ("SEEK_END", "standard"),
    ("LOCK_SH", "standard"),
    ("LOCK_EX", "standard"),
    ("LOCK_UN", "standard"),
    ("LOCK_NB", "standard"),
    ("STREAM_NOTIFY_CONNECT", "standard"),
    ("STREAM_NOTIFY_AUTH_REQUIRED", "standard"),
    ("STREAM_NOTIFY_AUTH_RESULT", "standard"),
    ("STREAM_NOTIFY_MIME_TYPE_IS", "standard"),
    ("STREAM_NOTIFY_FILE_SIZE_IS", "standard"),
    ("STREAM_NOTIFY_REDIRECTED", "standard"),
    ("STREAM_NOTIFY_PROGRESS", "standard"),
    ("STREAM_NOTIFY_FAILURE", "standard"),
    ("STREAM_NOTIFY_COMPLETED", "standard"),
    ("STREAM_NOTIFY_RESOLVE", "standard"),
    ("STREAM_NOTIFY_SEVERITY_INFO", "standard"),
    ("STREAM_NOTIFY_SEVERITY_WARN", "standard"),
    ("STREAM_NOTIFY_SEVERITY_ERR", "standard"),
    ("STREAM_FILTER_READ", "standard"),
    ("STREAM_FILTER_WRITE", "standard"),
    ("STREAM_FILTER_ALL", "standard"),
    ("STREAM_CLIENT_PERSISTENT", "standard"),
    ("STREAM_CLIENT_ASYNC_CONNECT", "standard"),
    ("STREAM_CLIENT_CONNECT", "standard"),
    ("STREAM_CRYPTO_METHOD_ANY_CLIENT", "standard"),
    ("STREAM_CRYPTO_METHOD_SSLv2_CLIENT", "standard"),
    ("STREAM_CRYPTO_METHOD_SSLv3_CLIENT", "standard"),
    ("STREAM_CRYPTO_METHOD_SSLv23_CLIENT", "standard"),
    ("STREAM_CRYPTO_METHOD_TLS_CLIENT", "standard"),
    ("STREAM_CRYPTO_METHOD_TLSv1_0_CLIENT", "standard"),
    ("STREAM_CRYPTO_METHOD_TLSv1_1_CLIENT", "standard"),
    ("STREAM_CRYPTO_METHOD_TLSv1_2_CLIENT", "standard"),
    ("STREAM_CRYPTO_METHOD_TLSv1_3_CLIENT", "standard"),
    ("STREAM_CRYPTO_METHOD_ANY_SERVER", "standard"),
    ("STREAM_CRYPTO_METHOD_SSLv2_SERVER", "standard"),
    ("STREAM_CRYPTO_METHOD_SSLv3_SERVER", "standard"),
    ("STREAM_CRYPTO_METHOD_SSLv23_SERVER", "standard"),
    ("STREAM_CRYPTO_METHOD_TLS_SERVER", "standard"),
    ("STREAM_CRYPTO_METHOD_TLSv1_0_SERVER", "standard"),
    ("STREAM_CRYPTO_METHOD_TLSv1_1_SERVER", "standard"),
    ("STREAM_CRYPTO_METHOD_TLSv1_2_SERVER", "standard"),
    ("STREAM_CRYPTO_METHOD_TLSv1_3_SERVER", "standard"),
    ("STREAM_CRYPTO_PROTO_SSLv3", "standard"),
    ("STREAM_CRYPTO_PROTO_TLSv1_0", "standard"),
    ("STREAM_CRYPTO_PROTO_TLSv1_1", "standard"),
    ("STREAM_CRYPTO_PROTO_TLSv1_2", "standard"),
    ("STREAM_CRYPTO_PROTO_TLSv1_3", "standard"),
    ("STREAM_SHUT_RD", "standard"),
    ("STREAM_SHUT_WR", "standard"),
    ("STREAM_SHUT_RDWR", "standard"),
    ("STREAM_PF_INET", "standard"),
    ("STREAM_PF_INET6", "standard"),
    ("STREAM_PF_UNIX", "standard"),
    ("STREAM_IPPROTO_IP", "standard"),
    ("STREAM_IPPROTO_TCP", "standard"),
    ("STREAM_IPPROTO_UDP", "standard"),
    ("STREAM_IPPROTO_ICMP", "standard"),
    ("STREAM_IPPROTO_RAW", "standard"),
    ("STREAM_SOCK_STREAM", "standard"),
    ("STREAM_SOCK_DGRAM", "standard"),
    ("STREAM_SOCK_RAW", "standard"),
    ("STREAM_SOCK_SEQPACKET", "standard"),
    ("STREAM_SOCK_RDM", "standard"),
    ("STREAM_PEEK", "standard"),
    ("STREAM_OOB", "standard"),
    ("STREAM_SERVER_BIND", "standard"),
    ("STREAM_SERVER_LISTEN", "standard"),
    ("FILE_USE_INCLUDE_PATH", "standard"),
    ("FILE_IGNORE_NEW_LINES", "standard"),
    ("FILE_SKIP_EMPTY_LINES", "standard"),
    ("FILE_APPEND", "standard"),
    ("FILE_NO_DEFAULT_CONTEXT", "standard"),
    ("FILE_TEXT", "standard"),
    ("FILE_BINARY", "standard"),
    ("FNM_NOESCAPE", "standard"),
    ("FNM_PATHNAME", "standard"),
    ("FNM_PERIOD", "standard"),
    ("FNM_CASEFOLD", "standard"),
    ("PASSWORD_DEFAULT", "standard"),
    ("PASSWORD_BCRYPT", "standard"),
    ("PASSWORD_BCRYPT_DEFAULT_COST", "standard"),
    #[cfg(not(feature = "ext-sodium"))]
    ("PASSWORD_ARGON2I", "standard"),
    #[cfg(not(feature = "ext-sodium"))]
    ("PASSWORD_ARGON2ID", "standard"),
    #[cfg(not(feature = "ext-sodium"))]
    ("PASSWORD_ARGON2_PROVIDER", "standard"),
    #[cfg(not(feature = "ext-sodium"))]
    ("PASSWORD_ARGON2_DEFAULT_MEMORY_COST", "standard"),
    #[cfg(not(feature = "ext-sodium"))]
    ("PASSWORD_ARGON2_DEFAULT_TIME_COST", "standard"),
    #[cfg(not(feature = "ext-sodium"))]
    ("PASSWORD_ARGON2_DEFAULT_THREADS", "standard"),
    ("PSFS_PASS_ON", "standard"),
    ("PSFS_FEED_ME", "standard"),
    ("PSFS_ERR_FATAL", "standard"),
    ("PSFS_FLAG_NORMAL", "standard"),
    ("PSFS_FLAG_FLUSH_INC", "standard"),
    ("PSFS_FLAG_FLUSH_CLOSE", "standard"),
    ("MSG_IPC_NOWAIT", "sysvmsg"),
    ("MSG_EAGAIN", "sysvmsg"),
    ("MSG_ENOMSG", "sysvmsg"),
    ("MSG_NOERROR", "sysvmsg"),
    ("MSG_EXCEPT", "sysvmsg"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_ASP", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_CDATA", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_COMMENT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_DOCTYPE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_END", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_JSTE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_PHP", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_PROCINS", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_ROOT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_SECTION", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_START", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_STARTEND", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_TEXT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_NODETYPE_XMLDECL", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_A", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_ABBR", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_ACRONYM", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_ADDRESS", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_ALIGN", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_APPLET", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_AREA", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_ARTICLE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_ASIDE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_AUDIO", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_B", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BASE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BASEFONT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BDI", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BDO", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BGSOUND", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BIG", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BLINK", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BLOCKQUOTE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BODY", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BR", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_BUTTON", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_CANVAS", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_CAPTION", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_CENTER", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_CITE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_CODE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_COL", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_COLGROUP", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_COMMAND", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_COMMENT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DATALIST", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DD", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DEL", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DETAILS", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DFN", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DIALOG", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DIR", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DIV", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DL", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_DT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_EM", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_EMBED", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_FIELDSET", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_FIGCAPTION", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_FIGURE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_FONT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_FOOTER", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_FORM", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_FRAME", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_FRAMESET", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_H1", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_H2", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_H3", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_H4", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_H5", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_H6", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_HEAD", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_HEADER", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_HGROUP", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_HR", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_HTML", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_I", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_IFRAME", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_ILAYER", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_IMG", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_INPUT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_INS", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_ISINDEX", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_KBD", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_KEYGEN", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_LABEL", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_LAYER", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_LEGEND", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_LI", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_LINK", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_LISTING", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_MAIN", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_MAP", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_MARK", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_MARQUEE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_MENU", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_MENUITEM", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_META", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_METER", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_MULTICOL", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_NAV", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_NOBR", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_NOEMBED", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_NOFRAMES", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_NOLAYER", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_NOSAVE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_NOSCRIPT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_OBJECT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_OL", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_OPTGROUP", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_OPTION", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_OUTPUT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_P", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_PARAM", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_PLAINTEXT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_PRE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_PROGRESS", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_Q", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_RB", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_RBC", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_RP", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_RT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_RTC", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_RUBY", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_S", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SAMP", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SCRIPT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SECTION", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SELECT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SERVER", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SERVLET", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SMALL", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SOURCE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SPACER", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SPAN", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_STRIKE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_STRONG", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_STYLE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SUB", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SUMMARY", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_SUP", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TABLE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TBODY", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TD", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TEMPLATE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TEXTAREA", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TFOOT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TH", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_THEAD", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TIME", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TITLE", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TR", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TRACK", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_TT", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_U", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_UL", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_UNKNOWN", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_VAR", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_VIDEO", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_WBR", "tidy"),
    #[cfg(feature = "ext-tidy")]
    ("TIDY_TAG_XMP", "tidy"),
    ("T_LNUMBER", "tokenizer"),
    ("T_DNUMBER", "tokenizer"),
    ("T_STRING", "tokenizer"),
    ("T_NAME_FULLY_QUALIFIED", "tokenizer"),
    ("T_NAME_RELATIVE", "tokenizer"),
    ("T_NAME_QUALIFIED", "tokenizer"),
    ("T_VARIABLE", "tokenizer"),
    ("T_INLINE_HTML", "tokenizer"),
    ("T_ENCAPSED_AND_WHITESPACE", "tokenizer"),
    ("T_CONSTANT_ENCAPSED_STRING", "tokenizer"),
    ("T_STRING_VARNAME", "tokenizer"),
    ("T_NUM_STRING", "tokenizer"),
    ("T_INCLUDE", "tokenizer"),
    ("T_INCLUDE_ONCE", "tokenizer"),
    ("T_EVAL", "tokenizer"),
    ("T_REQUIRE", "tokenizer"),
    ("T_REQUIRE_ONCE", "tokenizer"),
    ("T_LOGICAL_OR", "tokenizer"),
    ("T_LOGICAL_XOR", "tokenizer"),
    ("T_LOGICAL_AND", "tokenizer"),
    ("T_PRINT", "tokenizer"),
    ("T_YIELD", "tokenizer"),
    ("T_YIELD_FROM", "tokenizer"),
    ("T_INSTANCEOF", "tokenizer"),
    ("T_NEW", "tokenizer"),
    ("T_CLONE", "tokenizer"),
    ("T_EXIT", "tokenizer"),
    ("T_IF", "tokenizer"),
    ("T_ELSEIF", "tokenizer"),
    ("T_ELSE", "tokenizer"),
    ("T_ENDIF", "tokenizer"),
    ("T_ECHO", "tokenizer"),
    ("T_DO", "tokenizer"),
    ("T_WHILE", "tokenizer"),
    ("T_ENDWHILE", "tokenizer"),
    ("T_FOR", "tokenizer"),
    ("T_ENDFOR", "tokenizer"),
    ("T_FOREACH", "tokenizer"),
    ("T_ENDFOREACH", "tokenizer"),
    ("T_DECLARE", "tokenizer"),
    ("T_ENDDECLARE", "tokenizer"),
    ("T_AS", "tokenizer"),
    ("T_SWITCH", "tokenizer"),
    ("T_ENDSWITCH", "tokenizer"),
    ("T_CASE", "tokenizer"),
    ("T_DEFAULT", "tokenizer"),
    ("T_MATCH", "tokenizer"),
    ("T_BREAK", "tokenizer"),
    ("T_CONTINUE", "tokenizer"),
    ("T_GOTO", "tokenizer"),
    ("T_FUNCTION", "tokenizer"),
    ("T_FN", "tokenizer"),
    ("T_CONST", "tokenizer"),
    ("T_RETURN", "tokenizer"),
    ("T_TRY", "tokenizer"),
    ("T_CATCH", "tokenizer"),
    ("T_FINALLY", "tokenizer"),
    ("T_THROW", "tokenizer"),
    ("T_USE", "tokenizer"),
    ("T_INSTEADOF", "tokenizer"),
    ("T_GLOBAL", "tokenizer"),
    ("T_STATIC", "tokenizer"),
    ("T_ABSTRACT", "tokenizer"),
    ("T_FINAL", "tokenizer"),
    ("T_PRIVATE", "tokenizer"),
    ("T_PROTECTED", "tokenizer"),
    ("T_PUBLIC", "tokenizer"),
    ("T_PRIVATE_SET", "tokenizer"),
    ("T_PROTECTED_SET", "tokenizer"),
    ("T_PUBLIC_SET", "tokenizer"),
    ("T_READONLY", "tokenizer"),
    ("T_VAR", "tokenizer"),
    ("T_UNSET", "tokenizer"),
    ("T_ISSET", "tokenizer"),
    ("T_EMPTY", "tokenizer"),
    ("T_HALT_COMPILER", "tokenizer"),
    ("T_CLASS", "tokenizer"),
    ("T_TRAIT", "tokenizer"),
    ("T_INTERFACE", "tokenizer"),
    ("T_ENUM", "tokenizer"),
    ("T_EXTENDS", "tokenizer"),
    ("T_IMPLEMENTS", "tokenizer"),
    ("T_NAMESPACE", "tokenizer"),
    ("T_LIST", "tokenizer"),
    ("T_ARRAY", "tokenizer"),
    ("T_CALLABLE", "tokenizer"),
    ("T_LINE", "tokenizer"),
    ("T_FILE", "tokenizer"),
    ("T_DIR", "tokenizer"),
    ("T_CLASS_C", "tokenizer"),
    ("T_TRAIT_C", "tokenizer"),
    ("T_METHOD_C", "tokenizer"),
    ("T_FUNC_C", "tokenizer"),
    ("T_PROPERTY_C", "tokenizer"),
    ("T_NS_C", "tokenizer"),
    ("T_ATTRIBUTE", "tokenizer"),
    ("T_PLUS_EQUAL", "tokenizer"),
    ("T_MINUS_EQUAL", "tokenizer"),
    ("T_MUL_EQUAL", "tokenizer"),
    ("T_DIV_EQUAL", "tokenizer"),
    ("T_CONCAT_EQUAL", "tokenizer"),
    ("T_MOD_EQUAL", "tokenizer"),
    ("T_AND_EQUAL", "tokenizer"),
    ("T_OR_EQUAL", "tokenizer"),
    ("T_XOR_EQUAL", "tokenizer"),
    ("T_SL_EQUAL", "tokenizer"),
    ("T_SR_EQUAL", "tokenizer"),
    ("T_COALESCE_EQUAL", "tokenizer"),
    ("T_BOOLEAN_OR", "tokenizer"),
    ("T_BOOLEAN_AND", "tokenizer"),
    ("T_IS_EQUAL", "tokenizer"),
    ("T_IS_NOT_EQUAL", "tokenizer"),
    ("T_IS_IDENTICAL", "tokenizer"),
    ("T_IS_NOT_IDENTICAL", "tokenizer"),
    ("T_IS_SMALLER_OR_EQUAL", "tokenizer"),
    ("T_IS_GREATER_OR_EQUAL", "tokenizer"),
    ("T_SPACESHIP", "tokenizer"),
    ("T_SL", "tokenizer"),
    ("T_SR", "tokenizer"),
    ("T_INC", "tokenizer"),
    ("T_DEC", "tokenizer"),
    ("T_INT_CAST", "tokenizer"),
    ("T_DOUBLE_CAST", "tokenizer"),
    ("T_STRING_CAST", "tokenizer"),
    ("T_ARRAY_CAST", "tokenizer"),
    ("T_OBJECT_CAST", "tokenizer"),
    ("T_BOOL_CAST", "tokenizer"),
    ("T_UNSET_CAST", "tokenizer"),
    ("T_VOID_CAST", "tokenizer"),
    ("T_OBJECT_OPERATOR", "tokenizer"),
    ("T_NULLSAFE_OBJECT_OPERATOR", "tokenizer"),
    ("T_DOUBLE_ARROW", "tokenizer"),
    ("T_COMMENT", "tokenizer"),
    ("T_DOC_COMMENT", "tokenizer"),
    ("T_OPEN_TAG", "tokenizer"),
    ("T_OPEN_TAG_WITH_ECHO", "tokenizer"),
    ("T_CLOSE_TAG", "tokenizer"),
    ("T_WHITESPACE", "tokenizer"),
    ("T_START_HEREDOC", "tokenizer"),
    ("T_END_HEREDOC", "tokenizer"),
    ("T_DOLLAR_OPEN_CURLY_BRACES", "tokenizer"),
    ("T_CURLY_OPEN", "tokenizer"),
    ("T_PAAMAYIM_NEKUDOTAYIM", "tokenizer"),
    ("T_NS_SEPARATOR", "tokenizer"),
    ("T_ELLIPSIS", "tokenizer"),
    ("T_COALESCE", "tokenizer"),
    ("T_POW", "tokenizer"),
    ("T_POW_EQUAL", "tokenizer"),
    ("T_PIPE", "tokenizer"),
    ("T_AMPERSAND_FOLLOWED_BY_VAR_OR_VARARG", "tokenizer"),
    ("T_AMPERSAND_NOT_FOLLOWED_BY_VAR_OR_VARARG", "tokenizer"),
    ("T_BAD_CHARACTER", "tokenizer"),
    ("T_DOUBLE_COLON", "tokenizer"),
    ("TOKEN_PARSE", "tokenizer"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_NONE", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_NO_MEMORY", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_SYNTAX", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_NO_ELEMENTS", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_INVALID_TOKEN", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_UNCLOSED_TOKEN", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_PARTIAL_CHAR", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_TAG_MISMATCH", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_DUPLICATE_ATTRIBUTE", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_JUNK_AFTER_DOC_ELEMENT", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_PARAM_ENTITY_REF", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_UNDEFINED_ENTITY", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_RECURSIVE_ENTITY_REF", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_ASYNC_ENTITY", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_BAD_CHAR_REF", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_BINARY_ENTITY_REF", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_ATTRIBUTE_EXTERNAL_ENTITY_REF", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_MISPLACED_XML_PI", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_UNKNOWN_ENCODING", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_INCORRECT_ENCODING", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_UNCLOSED_CDATA_SECTION", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_ERROR_EXTERNAL_ENTITY_HANDLING", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_OPTION_CASE_FOLDING", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_OPTION_TARGET_ENCODING", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_OPTION_SKIP_TAGSTART", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_OPTION_SKIP_WHITE", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_OPTION_PARSE_HUGE", "xml"),
    #[cfg(feature = "ext-xml")]
    ("XML_SAX_IMPL", "xml"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_CLONE_AUTO", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_CLONE_NEVER", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_CLONE_ALWAYS", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_SECPREF_NONE", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_SECPREF_READ_FILE", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_SECPREF_WRITE_FILE", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_SECPREF_CREATE_DIRECTORY", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_SECPREF_READ_NETWORK", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_SECPREF_WRITE_NETWORK", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("XSL_SECPREF_DEFAULT", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("LIBXSLT_VERSION", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("LIBXSLT_DOTTED_VERSION", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("LIBEXSLT_VERSION", "xsl"),
    #[cfg(feature = "ext-xsl")]
    ("LIBEXSLT_DOTTED_VERSION", "xsl"),
    #[cfg(feature = "ext-zlib")]
    ("FORCE_GZIP", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("FORCE_DEFLATE", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_ENCODING_RAW", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_ENCODING_GZIP", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_ENCODING_DEFLATE", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_NO_FLUSH", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_PARTIAL_FLUSH", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_SYNC_FLUSH", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_FULL_FLUSH", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_BLOCK", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_FINISH", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_FILTERED", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_HUFFMAN_ONLY", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_RLE", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_FIXED", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_DEFAULT_STRATEGY", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_VERSION", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_VERNUM", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_OK", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_STREAM_END", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_NEED_DICT", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_ERRNO", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_STREAM_ERROR", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_DATA_ERROR", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_MEM_ERROR", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_BUF_ERROR", "zlib"),
    #[cfg(feature = "ext-zlib")]
    ("ZLIB_VERSION_ERROR", "zlib"),
    ("PHP_VERSION", "Core"),
    ("PHP_MAJOR_VERSION", "Core"),
    ("PHP_MINOR_VERSION", "Core"),
    ("PHP_RELEASE_VERSION", "Core"),
    ("PHP_EXTRA_VERSION", "Core"),
    ("PHP_VERSION_ID", "Core"),
    ("PHP_BUILD_DATE", "Core"),
    ("PHP_BUILD_PROVIDER", "Core"),
    ("PHP_ZTS", "Core"),
    ("PHP_DEBUG", "Core"),
    ("PHP_OS", "Core"),
    ("PHP_OS_FAMILY", "Core"),
    ("DEFAULT_INCLUDE_PATH", "Core"),
    ("PEAR_INSTALL_DIR", "Core"),
    ("PEAR_EXTENSION_DIR", "Core"),
    ("PHP_EXTENSION_DIR", "Core"),
    ("PHP_PREFIX", "Core"),
    ("PHP_BINDIR", "Core"),
    ("PHP_SBINDIR", "Core"),
    ("PHP_MANDIR", "Core"),
    ("PHP_LIBDIR", "Core"),
    ("PHP_DATADIR", "Core"),
    ("PHP_SYSCONFDIR", "Core"),
    ("PHP_LOCALSTATEDIR", "Core"),
    ("PHP_CONFIG_FILE_PATH", "Core"),
    ("PHP_CONFIG_FILE_SCAN_DIR", "Core"),
    ("PHP_SHLIB_SUFFIX", "Core"),
    ("PHP_EOL", "Core"),
    ("PHP_MAXPATHLEN", "Core"),
    ("PHP_INT_MAX", "Core"),
    ("PHP_INT_MIN", "Core"),
    ("PHP_INT_SIZE", "Core"),
    ("PHP_FD_SETSIZE", "Core"),
    ("PHP_FLOAT_DIG", "Core"),
    ("PHP_FLOAT_EPSILON", "Core"),
    ("PHP_FLOAT_MAX", "Core"),
    ("PHP_FLOAT_MIN", "Core"),
    ("PHP_WINDOWS_VERSION_MAJOR", "Core"),
    ("PHP_WINDOWS_VERSION_MINOR", "Core"),
    ("PHP_WINDOWS_VERSION_BUILD", "Core"),
    ("PHP_WINDOWS_VERSION_PLATFORM", "Core"),
    ("PHP_WINDOWS_VERSION_SP_MAJOR", "Core"),
    ("PHP_WINDOWS_VERSION_SP_MINOR", "Core"),
    ("PHP_WINDOWS_VERSION_SUITEMASK", "Core"),
    ("PHP_WINDOWS_VERSION_PRODUCTTYPE", "Core"),
    ("PHP_WINDOWS_NT_DOMAIN_CONTROLLER", "Core"),
    ("PHP_WINDOWS_NT_SERVER", "Core"),
    ("PHP_WINDOWS_NT_WORKSTATION", "Core"),
    ("PHP_OUTPUT_HANDLER_START", "Core"),
    ("PHP_OUTPUT_HANDLER_WRITE", "Core"),
    ("PHP_OUTPUT_HANDLER_FLUSH", "Core"),
    ("PHP_OUTPUT_HANDLER_CLEAN", "Core"),
    ("PHP_OUTPUT_HANDLER_FINAL", "Core"),
    ("PHP_OUTPUT_HANDLER_CONT", "Core"),
    ("PHP_OUTPUT_HANDLER_END", "Core"),
    ("PHP_OUTPUT_HANDLER_CLEANABLE", "Core"),
    ("PHP_OUTPUT_HANDLER_FLUSHABLE", "Core"),
    ("PHP_OUTPUT_HANDLER_REMOVABLE", "Core"),
    ("PHP_OUTPUT_HANDLER_STDFLAGS", "Core"),
    ("PHP_OUTPUT_HANDLER_STARTED", "Core"),
    ("PHP_OUTPUT_HANDLER_DISABLED", "Core"),
    ("PHP_OUTPUT_HANDLER_PROCESSED", "Core"),
    ("UPLOAD_ERR_OK", "Core"),
    ("UPLOAD_ERR_INI_SIZE", "Core"),
    ("UPLOAD_ERR_FORM_SIZE", "Core"),
    ("UPLOAD_ERR_PARTIAL", "Core"),
    ("UPLOAD_ERR_NO_FILE", "Core"),
    ("UPLOAD_ERR_NO_TMP_DIR", "Core"),
    ("UPLOAD_ERR_CANT_WRITE", "Core"),
    ("UPLOAD_ERR_EXTENSION", "Core"),
    ("ZEND_VERIFY_TYPE_INFERENCE", "Core"),
    ("PHP_SAPI", "Core"),
    ("PHP_BINARY", "Core"),
];

pub(super) static DEPRECATED_CONSTS: &[(&str, &str, &str)] = &[
    ("ASSERT_ACTIVE", "8.3", "as assert_options() is deprecated"),
    ("ASSERT_BAIL", "8.3", "as assert_options() is deprecated"),
    (
        "ASSERT_CALLBACK",
        "8.3",
        "as assert_options() is deprecated",
    ),
    (
        "ASSERT_EXCEPTION",
        "8.3",
        "as assert_options() is deprecated",
    ),
    ("ASSERT_WARNING", "8.3", "as assert_options() is deprecated"),
    #[cfg(feature = "ext-curl")]
    (
        "CURLOPT_BINARYTRANSFER",
        "8.4",
        "as it had no effect since 5.1.2",
    ),
    (
        "DATE_RFC7231",
        "8.5",
        "as this format ignores the associated timezone and always uses GMT",
    ),
    #[cfg(feature = "ext-dom")]
    ("DOM_PHP_ERR", "8.4", "as it is no longer used"),
    ("E_STRICT", "8.4", "the error level was removed"),
    ("FILE_BINARY", "8.1", "as the constant has no effect"),
    ("FILE_TEXT", "8.1", "as the constant has no effect"),
    (
        "FILTER_SANITIZE_STRING",
        "8.1",
        "use htmlspecialchars() instead",
    ),
    (
        "FILTER_SANITIZE_STRIPPED",
        "8.1",
        "use htmlspecialchars() instead",
    ),
    (
        "MHASH_ADLER32",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_CRC32",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_CRC32B",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_CRC32C",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_FNV132",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_FNV164",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_FNV1A32",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_FNV1A64",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_GOST",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_HAVAL128",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_HAVAL160",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_HAVAL192",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_HAVAL224",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_HAVAL256",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_JOAAT",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_MD2",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_MD4",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_MD5",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_MURMUR3A",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_MURMUR3C",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_MURMUR3F",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_RIPEMD128",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_RIPEMD160",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_RIPEMD256",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_RIPEMD320",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_SHA1",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_SHA224",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_SHA256",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_SHA384",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_SHA512",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_SNEFRU256",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_TIGER",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_TIGER128",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_TIGER160",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_WHIRLPOOL",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_XXH128",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_XXH3",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_XXH32",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MHASH_XXH64",
        "8.5",
        "as the mhash*() functions were deprecated",
    ),
    (
        "MT_RAND_PHP",
        "8.3",
        "as it uses a biased non-standard variant of Mt19937",
    ),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_DATA_TRUNCATED", "8.1", "as it was unused"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_IS_MARIADB", "8.2", "as it is always false"),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_NO_DATA", "8.1", "as it was unused"),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_BACKUP_LOG",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_GRANT",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_HOSTS",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_LOG",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_MASTER",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_REPLICA",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_SLAVE",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_STATUS",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_TABLES",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_REFRESH_THREADS",
        "8.4",
        "as mysqli_refresh() is deprecated",
    ),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_SERVER_PS_OUT_PARAMS", "8.1", "as it was unused"),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_SERVER_QUERY_NO_GOOD_INDEX_USED",
        "8.1",
        "as it was unused",
    ),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_SERVER_QUERY_NO_INDEX_USED",
        "8.1",
        "as it was unused",
    ),
    #[cfg(feature = "ext-mysqli")]
    ("MYSQLI_SERVER_QUERY_WAS_SLOW", "8.1", "as it was unused"),
    #[cfg(feature = "ext-mysqli")]
    (
        "MYSQLI_STORE_RESULT_COPY_DATA",
        "8.4",
        "as the mysqli_store_result() parameter is unused since 8.1",
    ),
    #[cfg(feature = "ext-imap")]
    ("NIL", "", ""),
    #[cfg(feature = "ext-pgsql")]
    (
        "PGSQL_LIBPQ_VERSION_STR",
        "8.0",
        "as it is the same as PGSQL_LIBPQ_VERSION",
    ),
    #[cfg(feature = "ext-soap")]
    (
        "SOAP_FUNCTIONS_ALL",
        "8.4",
        "as enabling all functions is a possible security concern",
    ),
    (
        "SUNFUNCS_RET_DOUBLE",
        "8.4",
        "as date_sunrise() and date_sunset() were deprecated in 8.1",
    ),
    (
        "SUNFUNCS_RET_STRING",
        "8.4",
        "as date_sunrise() and date_sunset() were deprecated in 8.1",
    ),
    (
        "SUNFUNCS_RET_TIMESTAMP",
        "8.4",
        "as date_sunrise() and date_sunset() were deprecated in 8.1",
    ),
    #[cfg(feature = "ext-intl")]
    (
        "U_MULTIPLE_DECIMAL_SEPERATORS",
        "8.3",
        "use U_MULTIPLE_DECIMAL_SEPARATORS instead",
    ),
];
