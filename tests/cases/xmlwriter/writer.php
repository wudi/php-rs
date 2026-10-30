<?php
// ---------------- the in-memory writer ----------------
$w = new XMLWriter();
var_dump($w->openMemory());
$w->setIndent(true);
$w->setIndentString('  ');
$w->startDocument('1.0', 'UTF-8');
$w->startElement('root');
$w->writeAttribute('a', '1');
$w->startElementNs('p', 'kid', 'urn:p');
$w->text("t & <x>\n");
$w->writeCData('c]]>d');
$w->writeComment('c');
$w->writePi('pi', 'data');
$w->endElement();
$w->endElement();
$w->endDocument();
echo $w->outputMemory(), "\n";

// ---------------- a file target: the stream resource ----------------
$path = tempnam(sys_get_temp_dir(), 'xmlww');
$w = new XMLWriter();
var_dump($w->openUri($path));
$w->startElement('a');
$w->writeElement('b', 'v');
$w->fullEndElement();
var_dump($w->flush());
$res = end(get_resources());
var_dump(get_resource_type($res));
var_dump(@fclose($res));
unset($w);
echo file_get_contents($path), "\n";
unlink($path);

// ---------------- procedural forms and failure returns ----------------
$w = xmlwriter_open_memory();
var_dump($w instanceof XMLWriter);
xmlwriter_start_element($w, 'x');
xmlwriter_text($w, 'y');
xmlwriter_end_element($w);
var_dump(xmlwriter_output_memory($w));
var_dump(xmlwriter_open_uri("a\0b"));
var_dump(xmlwriter_open_uri('/no/such/dir/f.xml'));
