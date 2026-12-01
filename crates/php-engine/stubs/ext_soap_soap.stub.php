<?php

/** @generate-class-entries */

// The reference build registers these from ext/soap; php-rs only
// carries the constants (the extension is not implemented).
const APACHE_MAP = UNKNOWN;
const SOAP_1_1 = UNKNOWN;
const SOAP_1_2 = UNKNOWN;
const SOAP_ACTOR_NEXT = UNKNOWN;
const SOAP_ACTOR_NONE = UNKNOWN;
const SOAP_ACTOR_UNLIMATERECEIVER = UNKNOWN;
const SOAP_AUTHENTICATION_BASIC = UNKNOWN;
const SOAP_AUTHENTICATION_DIGEST = UNKNOWN;
const SOAP_COMPRESSION_ACCEPT = UNKNOWN;
const SOAP_COMPRESSION_DEFLATE = UNKNOWN;
const SOAP_COMPRESSION_GZIP = UNKNOWN;
const SOAP_DOCUMENT = UNKNOWN;
const SOAP_ENCODED = UNKNOWN;
const SOAP_ENC_ARRAY = UNKNOWN;
const SOAP_ENC_OBJECT = UNKNOWN;
/**
 * @var int
 * @cvalue SOAP_FUNCTIONS_ALL
 */
#[\Deprecated(since: '8.4', message: 'as enabling all functions is a possible security concern')]
const SOAP_FUNCTIONS_ALL = UNKNOWN;
const SOAP_LITERAL = UNKNOWN;
const SOAP_PERSISTENCE_REQUEST = UNKNOWN;
const SOAP_PERSISTENCE_SESSION = UNKNOWN;
const SOAP_RPC = UNKNOWN;
const SOAP_SINGLE_ELEMENT_ARRAYS = UNKNOWN;
const SOAP_SSL_METHOD_SSLv2 = UNKNOWN;
const SOAP_SSL_METHOD_SSLv23 = UNKNOWN;
const SOAP_SSL_METHOD_SSLv3 = UNKNOWN;
const SOAP_SSL_METHOD_TLS = UNKNOWN;
const SOAP_USE_XSI_ARRAY_TYPE = UNKNOWN;
const SOAP_WAIT_ONE_WAY_CALLS = UNKNOWN;
const UNKNOWN_TYPE = UNKNOWN;
const WSDL_CACHE_BOTH = UNKNOWN;
const WSDL_CACHE_DISK = UNKNOWN;
const WSDL_CACHE_MEMORY = UNKNOWN;
const WSDL_CACHE_NONE = UNKNOWN;
const XSD_1999_NAMESPACE = UNKNOWN;
const XSD_1999_TIMEINSTANT = UNKNOWN;
const XSD_ANYTYPE = UNKNOWN;
const XSD_ANYURI = UNKNOWN;
const XSD_ANYXML = UNKNOWN;
const XSD_BASE64BINARY = UNKNOWN;
const XSD_BOOLEAN = UNKNOWN;
const XSD_BYTE = UNKNOWN;
const XSD_DATE = UNKNOWN;
const XSD_DATETIME = UNKNOWN;
const XSD_DECIMAL = UNKNOWN;
const XSD_DOUBLE = UNKNOWN;
const XSD_DURATION = UNKNOWN;
const XSD_ENTITIES = UNKNOWN;
const XSD_ENTITY = UNKNOWN;
const XSD_FLOAT = UNKNOWN;
const XSD_GDAY = UNKNOWN;
const XSD_GMONTH = UNKNOWN;
const XSD_GMONTHDAY = UNKNOWN;
const XSD_GYEAR = UNKNOWN;
const XSD_GYEARMONTH = UNKNOWN;
const XSD_HEXBINARY = UNKNOWN;
const XSD_ID = UNKNOWN;
const XSD_IDREF = UNKNOWN;
const XSD_IDREFS = UNKNOWN;
const XSD_INT = UNKNOWN;
const XSD_INTEGER = UNKNOWN;
const XSD_LANGUAGE = UNKNOWN;
const XSD_LONG = UNKNOWN;
const XSD_NAME = UNKNOWN;
const XSD_NAMESPACE = UNKNOWN;
const XSD_NCNAME = UNKNOWN;
const XSD_NEGATIVEINTEGER = UNKNOWN;
const XSD_NMTOKEN = UNKNOWN;
const XSD_NMTOKENS = UNKNOWN;
const XSD_NONNEGATIVEINTEGER = UNKNOWN;
const XSD_NONPOSITIVEINTEGER = UNKNOWN;
const XSD_NORMALIZEDSTRING = UNKNOWN;
const XSD_NOTATION = UNKNOWN;
const XSD_POSITIVEINTEGER = UNKNOWN;
const XSD_QNAME = UNKNOWN;
const XSD_SHORT = UNKNOWN;
const XSD_STRING = UNKNOWN;
const XSD_TIME = UNKNOWN;
const XSD_TOKEN = UNKNOWN;
const XSD_UNSIGNEDBYTE = UNKNOWN;
const XSD_UNSIGNEDINT = UNKNOWN;
const XSD_UNSIGNEDLONG = UNKNOWN;
const XSD_UNSIGNEDSHORT = UNKNOWN;

namespace Soap {
    /**
     * @strict-properties
     * @not-serializable
     */
    final class Url
    {
    }

    /**
     * @strict-properties
     * @not-serializable
     */
    final class Sdl
    {
    }
}

namespace {
    function use_soap_error_handler(bool $enable = true): bool {}

    function is_soap_fault(mixed $object): bool {}

    class SoapParam
    {
        public string $param_name;
        public mixed $param_data;

        public function __construct(mixed $data, string $name) {}
    }

    class SoapHeader
    {
        public string $namespace;
        public string $name;
        public mixed $data = null;
        public bool $mustUnderstand;
        public string|int|null $actor;

        public function __construct(string $namespace, string $name, mixed $data = UNKNOWN, bool $mustUnderstand = false, string|int|null $actor = null) {}
    }

    class SoapFault extends Exception
    {
        public string $faultstring;
        public ?string $faultcode = null;
        public ?string $faultcodens = null;
        public ?string $faultactor = null;
        public mixed $detail = null;
        public ?string $_name = null;
        public mixed $headerfault = null;
        public string $lang = "";

        public function __construct(array|string|null $code, string $string, ?string $actor = null, mixed $details = null, ?string $name = null, mixed $headerFault = null, string $lang = "") {}

        public function __toString(): string {}
    }

    class SoapVar
    {
        public int $enc_type;
        public mixed $enc_value = null;
        public ?string $enc_stype = null;
        public ?string $enc_ns = null;
        public ?string $enc_name = null;
        public ?string $enc_namens = null;

        public function __construct(mixed $data, ?int $encoding, ?string $typeName = null, ?string $typeNamespace = null, ?string $nodeName = null, ?string $nodeNamespace = null) {}
    }

    class SoapServer
    {
        private ?SoapFault $__soap_fault = null;

        public function __construct(?string $wsdl, array $options = []) {}

        /** @tentative-return-type */
        public function fault(string $code, string $string, string $actor = "", mixed $details = null, string $name = "", string $lang = ""): void {}

        /** @tentative-return-type */
        public function addSoapHeader(SoapHeader $header): void {}

        /** @tentative-return-type */
        public function setPersistence(int $mode): void {}

        /** @tentative-return-type */
        public function setClass(string $class, mixed ...$args): void {}

        /** @tentative-return-type */
        public function setObject(object $object): void {}

        /** @tentative-return-type */
        public function getFunctions(): array {}

        /**
         * @param array|string|int $functions
         * @tentative-return-type
         */
        public function addFunction($functions): void {}

        /** @tentative-return-type */
        public function handle(?string $request = null): void {}

        public function __getLastResponse(): ?string {}
    }

    class SoapClient
    {
        private ?string $uri = null;
        private ?int $style = null;
        private ?int $use = null;
        private ?string $location = null;
        private bool $trace = false;
        private ?int $compression = null;
        private ?Soap\Sdl $sdl = null;
        private ?array $typemap = null;
        /** @var resource|null */
        private $httpsocket = null;
        private ?Soap\Url $httpurl = null;
        private ?string $_login = null;
        private ?string $_password = null;
        private bool $_use_digest = false;
        private ?string $_digest = null;
        private ?string $_proxy_host = null;
        private ?int $_proxy_port = null;
        private ?string $_proxy_login = null;
        private ?string $_proxy_password = null;
        private bool $_exceptions = true;
        private ?string $_encoding = null;
        private ?array $_classmap = null;
        private ?int $_features = null;
        private int $_connection_timeout = 0;
        /** @var resource|null */
        private $_stream_context = null;
        private ?string $_user_agent = null;
        private bool $_keep_alive = true;
        private ?int $_ssl_method = null;
        private int $_soap_version;
        private ?int $_use_proxy = null;
        private array $_cookies = [];
        private ?array $__default_headers = null;
        private ?SoapFault $__soap_fault = null;
        private ?string $__last_request = null;
        private ?string $__last_response = null;
        private ?string $__last_request_headers = null;
        private ?string $__last_response_headers = null;

        public function __construct(?string $wsdl, array $options = []) {}

        /** @tentative-return-type */
        public function __call(string $name, array $args): mixed {}

        /**
         * @param SoapHeader|array|null $inputHeaders
         * @param array $outputHeaders
         * @tentative-return-type
         */
        public function __soapCall(string $name, array $args, ?array $options = null, $inputHeaders = null, &$outputHeaders = null): mixed {}

        /** @tentative-return-type */
        public function __getFunctions(): ?array {}
        /** @tentative-return-type */
        public function __getTypes(): ?array {}
        /** @tentative-return-type */
        public function __getLastRequest(): ?string {}
        /** @tentative-return-type */
        public function __getLastResponse(): ?string {}
        /** @tentative-return-type */
        public function __getLastRequestHeaders(): ?string {}
        /** @tentative-return-type */
        public function __getLastResponseHeaders(): ?string {}
        /** @tentative-return-type */
        public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): ?string {}
        /** @tentative-return-type */
        public function __setCookie(string $name, ?string $value = null): void {}
        /** @tentative-return-type */
        public function __getCookies(): array {}
        /**
         * @param SoapHeader|array|null $headers
         * @tentative-return-type
         */
        public function __setSoapHeaders($headers = null): bool {}
        /** @tentative-return-type */
        public function __setLocation(?string $location = null): ?string {}
    }
}
